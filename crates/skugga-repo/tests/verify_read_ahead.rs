//! Verifying reads the packs ahead and checks on several threads, and reports the same as if it
//! read each blob alone (verify-with-read-ahead).

mod common;

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{fs, panic, thread};

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::Index;
use skugga_format::blob::RECORD_HEADER_LEN;
use skugga_format::header::ObjectId;
use skugga_format::pack::PackEntry;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::ObjectName;
use skugga_repo::verify::{Finding, VerifyOptions, VerifyReport};
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use common::fault_storage::Op;
use common::fixture::{
    CHUNK_SIZE, back_up, back_up_without_reuse, copies_of, create, damage_copy, data_id, files,
    flip, map_ids, noise, noise_chunks, pack_files, record_reads,
};
use common::hooked::{OpenFiles, Read, Reply, open_with_reads};
use common::tombstoned::{path, retire};
use common::verified::{damage, open_logged, verify};

/// Room for all blobs of a session.
const PACK_SIZE: u32 = 32 << 20;
/// More than any of the small runs takes.
const TIME_LIMIT: Duration = Duration::from_secs(30);

type Copy = (ObjectName, PackEntry);

/// A backup of `count` chunks in one pack, and where the chunks are, in the order of the pack.
fn one_pack(count: u64) -> (TempDir, Vec<Copy>) {
    let dir = tempfile::tempdir().unwrap();
    let chunks = noise_chunks(0..count);
    back_up(&create(dir.path(), PACK_SIZE), "", &chunks).unwrap();
    let mut copies: Vec<_> = chunks
        .iter()
        .map(|raw| copies_of(dir.path(), data_id(raw))[0])
        .collect();
    copies.sort_by_key(|(_, entry)| entry.offset);
    assert!(copies.iter().all(|(pack, _)| *pack == copies[0].0));
    (dir, copies)
}

/// The position of the first byte of the content of a copy.
fn content_at((_, entry): &Copy) -> u64 {
    u64::from(entry.offset) + RECORD_HEADER_LEN as u64
}

fn covers(read: &Read, copy: &Copy) -> bool {
    read.covers(copy.0, content_at(copy))
}

/// Everything in a finding that a user can see.
fn described(report: &VerifyReport) -> Vec<String> {
    let describe = |it: &Finding| {
        format!(
            "{:?} {:?} {:?} {}",
            it.object, it.error, it.backups, it.is_damage
        )
    };
    let mut lines: Vec<_> = report.findings.iter().map(describe).collect();
    lines.push(format!(
        "{} {} {}",
        report.backups, report.blobs_read, report.bytes_read
    ));
    lines
}

#[test]
fn verify_joins_neighbouring_records() {
    let (dir, copies) = one_pack(128);
    let (repository, faults) = open_logged(dir.path());

    let report = verify(&repository);

    assert_eq!(damage(&report), []);
    let opens = faults.log().into_iter();
    let opens = opens.filter(|op| *op == Op::OpenRead(copies[0].0));
    // The directory, the map, and all data.
    assert_eq!(opens.count(), 3);
    let reads = record_reads(dir.path(), faults.reads());
    assert!(reads.len() <= 1 + 3, "{reads:?}");
    // The data comes after the map, in the order of the pack.
    assert!(reads.len() > 1 + 2, "{reads:?}");
    let is_in_order = |pair: &[(ObjectName, u64, u64)]| pair[0].2 <= pair[1].1;
    assert!(reads[1..].windows(2).all(is_in_order), "{reads:?}");
    assert_eq!(report.blobs_read, 1 + 128);
    let stored = pack_files(dir.path()).into_iter().flat_map(|it| it.2);
    let stored: u64 = stored.map(|entry| entry.info.record_len()).sum();
    assert_eq!(report.bytes_read, stored);
}

#[test]
fn bad_gap_is_not_reported_as_damage() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, PACK_SIZE);
    let chunks = noise_chunks(0..3);
    let all = back_up(&repository, "", &chunks).unwrap();
    back_up(&repository, "", &[chunks[0].clone(), chunks[2].clone()]).unwrap();
    repository.forget(&[all]).unwrap();
    let gap = copies_of(root, data_id(&chunks[1]))[0];

    let joined = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&joined);
    let (unreadable, _) = open_with_reads(root, move |read| {
        if !covers(read, &gap) {
            return Reply::Content;
        }
        counter.fetch_add(1, Ordering::SeqCst);
        Reply::Fail
    });
    let report = verify(&unreadable);
    assert_eq!(joined.load(Ordering::SeqCst), 1, "it was read along");
    assert_eq!(damage(&report), []);
    // The map of the backup that is left, and its chunks.
    assert_eq!(report.blobs_read, 1 + 2);

    damage_copy(root, &gap);
    assert_eq!(damage(&verify(&repository)), []);
}

/// Makes a backup of each of these chunks of `one_pack` alone.
fn back_up_each(root: &Path, copies: &[Copy]) -> Vec<ObjectId> {
    let repository = Repository::open(root).unwrap();
    let chunks = noise_chunks(0..copies.len() as u64);
    let backup_of = |(_, entry): &Copy| {
        let chunk = chunks.iter().find(|raw| data_id(raw) == entry.info.id);
        back_up(&repository, "", &[chunk.unwrap().clone()]).unwrap()
    };
    copies.iter().map(backup_of).collect()
}

#[test]
fn unreadable_record_does_not_hide_its_neighbours() {
    let (dir, copies) = one_pack(5);
    // A backup for each chunk shows which of them are bad.
    let backups = back_up_each(dir.path(), &copies);
    let affected = |finding: &Finding| -> Vec<usize> {
        let is_affected = |at: &usize| finding.backups.contains(&backups[*at]);
        (0..5).filter(is_affected).collect()
    };
    for victim in [0, 2, 4] {
        let copy = copies[victim];
        let on_read = move |read: &Read| match covers(read, &copy) {
            true => Reply::Fail,
            false => Reply::Content,
        };
        let (repository, _) = open_with_reads(dir.path(), on_read);
        // Something is damaged after it in the same request, and has to be found.
        let other = (victim + 1) % 5;
        damage_copy(dir.path(), &copies[other]);

        let report = verify(&repository);

        assert_eq!(report.blobs_read, 6 + 5, "{victim}");
        let [finding] = &report.findings[..] else {
            panic!("{victim}: {report:?}");
        };
        // The damage of the other one replaces the failure.
        assert!(
            matches!(finding.error, Error::Corrupt { .. }),
            "{finding:?}"
        );
        assert_eq!(affected(finding), [victim.min(other), victim.max(other)]);
        damage_copy(dir.path(), &copies[other]);

        let report = verify(&repository);
        assert_eq!(report.findings.len(), 1, "{victim}");
        let error = &report.findings[0].error;
        assert!(
            matches!(error, Error::Storage { .. }),
            "{victim}: {error:?}"
        );
        assert_eq!(affected(&report.findings[0]), [victim]);
    }
}

#[test]
fn wrong_data_is_reported_although_a_second_read_is_good() {
    let (dir, copies) = one_pack(5);
    let copy = copies[2];
    let reads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&reads);
    let (repository, _) = open_with_reads(dir.path(), move |read| {
        let is_first = covers(read, &copy) && counter.fetch_add(1, Ordering::SeqCst) == 0;
        match is_first {
            true => Reply::Flipped(content_at(&copy)),
            false => Reply::Content,
        }
    });

    let report = verify(&repository);

    assert_eq!(damage(&report).len(), 1);
    assert!(matches!(report.findings[0].error, Error::Corrupt { .. }));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

/// Whether this is the first request for data in a pack, or the opening of the pack for it, after
/// `seen`.
fn is_first_request(seen: &[Read], read: &Read, is_opening: bool) -> bool {
    // The first two are for the directory and the map.
    let opens = seen.iter().filter(|it| it.is_open()).count();
    match is_opening {
        true => opens == 2 && read.is_open(),
        false => opens == 3 && seen.last().is_some_and(Read::is_open),
    }
}

/// The first request of two in a pack fails once, or the opening of the pack for it.
#[test]
fn failure_that_does_not_recur_is_not_reported() {
    // 63 chunks and their headers fit into the first request.
    let (dir, copies) = one_pack(70);
    let pack = copies[0].0;
    for fails_open in [true, false] {
        let log = Arc::new(Mutex::new(Vec::<Read>::new()));
        let seen = Arc::clone(&log);
        let (repository, _) = open_with_reads(dir.path(), move |read| {
            let mut seen = seen.lock().unwrap();
            let is_due = is_first_request(&seen, read, fails_open);
            seen.extend((read.file == pack).then_some(*read));
            match is_due && read.file == pack {
                true => Reply::Fail,
                false => Reply::Content,
            }
        });

        let report = verify(&repository);

        assert_eq!(damage(&report), [], "{fails_open}");
        assert_eq!(report.blobs_read, 1 + 70);
        let log = log.lock().unwrap();
        // The pack is opened again for the second request, and for each record of the first.
        let opens = log.iter().filter(|it| it.is_open()).count();
        assert_eq!(opens, 3 + 1 + 63, "{fails_open}");
        let second = log.iter().filter(|it| covers(it, &copies[69]));
        assert!(second.eq(log.iter().filter(|it| covers(it, &copies[63]))));
    }
}

/// The damaged length reaches into the next record, which is only there if both are read together.
#[test]
fn damaged_length_is_reported_the_same_with_read_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let chunks = [vec![compressible(0)], noise_chunks(1..3)].concat();
    back_up(&create(root, PACK_SIZE), "", &chunks).unwrap();
    let records = records_of(root);
    let copy = copies_of(root, data_id(&chunks[0]))[0];
    // The second byte of the stored length.
    flip(root, copy.0, copy.1.offset as usize + 13);

    let [ahead, alone] = [false, true].map(|reads_alone| {
        let repository = open_harmed(root, (records.clone(), vec![]), reads_alone);
        verify(&repository)
    });

    assert_eq!(damage(&ahead).len(), 1);
    assert_eq!(described(&ahead), described(&alone));
}

/// A full chunk that is stored compressed.
fn compressible(seed: u64) -> Vec<u8> {
    let part = noise(seed, 1000);
    part.into_iter().cycle().take(CHUNK_SIZE as usize).collect()
}

#[test]
fn retiring_reads_unreferenced_copies_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let forgotten = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    let map = copies_of(root, map_ids(&repository, &forgotten)[0])[0];
    back_up(&repository, "", &noise_chunks(2..4)).unwrap();
    repository.forget(&[forgotten]).unwrap();
    let data = copies_of(root, data_id(&noise_chunks(0..1)[0]))[0];
    let bad = [data, map];
    bad.iter().for_each(|copy| damage_copy(root, copy));

    let reads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&reads);
    let (repository, _) = open_with_reads(root, move |read| {
        let is_bad = bad.iter().any(|copy| covers(read, copy));
        counter.fetch_add(usize::from(is_bad), Ordering::SeqCst);
        Reply::Content
    });
    assert_eq!(damage(&verify(&repository)), []);
    assert_eq!(reads.load(Ordering::SeqCst), 0);

    let report = retire(&repository).unwrap();
    let mut expected = bad.map(|(pack, _)| pack);
    expected.sort();
    let retired = report.retired.iter().map(|id| ObjectName::Pack(*id));
    assert_eq!(retired.collect::<Vec<_>>(), expected);
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}

/// Sleeps for up to 3 ms, differently for each run and each read.
fn delay(run: usize, read: &Read) {
    let mixed = (read.start + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (run + 8);
    thread::sleep(Duration::from_micros(mixed % 3000));
}

#[test]
fn verify_report_does_not_depend_on_timing() {
    // More than three requests of 4 MiB.
    let (dir, copies) = one_pack(220);
    let root = dir.path();
    let pack = copies[0].0;
    // Another problem than that of a changed content.
    let header = copies[10].1.offset as usize;
    damage_copy(root, &copies[200]);
    let content_error = described(&verify(&Repository::open(root).unwrap()));
    flip(root, pack, header);
    let expected = described(&verify(&Repository::open(root).unwrap()));
    assert_ne!(expected, content_error, "the first one counts");

    for run in 0..10 {
        let (repository, _) = open_with_reads(root, move |read| {
            delay(run, read);
            Reply::Content
        });
        assert_eq!(described(&verify(&repository)), expected, "run {run}");
    }
}

/// Verifies in another thread. `Err` is a panic. Fails if that takes too long or if a file is
/// still open afterwards.
fn watched(
    (repository, files): (Repository, OpenFiles),
    cancel: CancelToken,
) -> thread::Result<Result<VerifyReport, Error>> {
    let run = AssertUnwindSafe(move || repository.verify(&VerifyOptions::default(), &cancel));
    let run = thread::spawn(move || panic::catch_unwind(run));
    let start = Instant::now();
    while !run.is_finished() {
        assert!(start.elapsed() < TIME_LIMIT, "verify hangs");
        thread::sleep(Duration::from_micros(200));
    }
    let result = run.join().unwrap();
    assert_eq!(files.count(), 0, "a thread goes on");
    result
}

/// Three packs with several chunks each.
fn several_packs() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 4 * CHUNK_SIZE);
    back_up(&repository, "", &noise_chunks(0..12)).unwrap();
    assert!(pack_files(dir.path()).len() >= 3);
    dir
}

/// How many reads a verification of an intact repository needs.
fn count_reads(root: &Path) -> usize {
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    let all = open_with_reads(root, move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Reply::Content
    });
    watched(all, CancelToken::default()).unwrap().unwrap();
    count.load(Ordering::SeqCst)
}

#[test]
fn ended_verify_leaves_no_thread_behind() {
    let dir = several_packs();
    let reads = count_reads(dir.path());

    for at in 0..reads {
        let cancel = CancelToken::default();
        let (token, counter) = (cancel.clone(), AtomicUsize::new(0));
        let cancelled = open_with_reads(dir.path(), move |_| {
            let is_due = counter.fetch_add(1, Ordering::SeqCst) == at;
            is_due.then(|| token.cancel());
            Reply::Content
        });
        let result = watched(cancelled, cancel).unwrap();
        // During the last read, too.
        assert!(matches!(result, Err(Error::Cancelled)), "{at}: {result:?}");
    }

    // The repository disappears: its configuration cannot be read either.
    for at in 0..reads {
        let counter = AtomicUsize::new(0);
        let gone = open_with_reads(dir.path(), move |_| {
            match counter.fetch_add(1, Ordering::SeqCst) >= at {
                true => Reply::Fail,
                false => Reply::Content,
            }
        });
        let result = watched(gone, CancelToken::default()).unwrap();
        assert!(
            matches!(result, Err(Error::Storage { .. })),
            "{at}: {result:?}"
        );
    }
}

#[test]
fn thread_that_dies_never_gives_a_report() {
    let dir = several_packs();
    for at in 0..count_reads(dir.path()) {
        let counter = AtomicUsize::new(0);
        let dying = open_with_reads(dir.path(), move |_| {
            let number = counter.fetch_add(1, Ordering::SeqCst);
            assert_ne!(number, at, "injected panic");
            Reply::Content
        });
        assert!(watched(dying, CancelToken::default()).is_err(), "{at}");
    }
}

/// The request failed, so each of its records is read alone. The first of those reads cancels.
#[test]
fn cancel_ends_the_single_reads() {
    let (dir, copies) = one_pack(5);
    let singles = Arc::new(AtomicUsize::new(0));
    let cancel = CancelToken::default();
    let (counter, token) = (Arc::clone(&singles), cancel.clone());
    let failing = open_with_reads(dir.path(), move |read| {
        match copies.iter().filter(|copy| covers(read, copy)).count() {
            0 => Reply::Content,
            1 => {
                counter.fetch_add(1, Ordering::SeqCst);
                token.cancel();
                Reply::Content
            }
            _ => Reply::Fail,
        }
    });

    let result = watched(failing, cancel).unwrap();

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(singles.load(Ordering::SeqCst), 1);
}

#[test]
fn at_most_one_request_starts_after_a_cancel() {
    // More than three requests of 4 MiB.
    let (dir, copies) = one_pack(220);
    let requests = |cancel_at| {
        let requests = Arc::new(AtomicUsize::new(0));
        let cancel = CancelToken::default();
        let (counter, token) = (Arc::clone(&requests), cancel.clone());
        let copies = copies.clone();
        let (repository, _) = open_with_reads(dir.path(), move |read| {
            let is_data = copies.iter().any(|copy| covers(read, copy));
            let is_due = is_data && counter.fetch_add(1, Ordering::SeqCst) == cancel_at;
            is_due.then(|| token.cancel());
            Reply::Content
        });
        let _ = repository.verify(&VerifyOptions::default(), &cancel);
        requests.load(Ordering::SeqCst)
    };
    let all = requests(usize::MAX);
    assert!(all > 3);
    for at in 0..all {
        assert!(requests(at) <= at + 2, "{at} of {all}");
    }
}

/// What is wrong with a pack.
#[derive(Debug, Clone, Copy)]
enum Harm {
    /// A byte of one of its records is changed, in the header, the content or the padding.
    Changed(Index, Index),
    /// A byte of one of its records makes each read fail that covers it.
    Unreadable(Index),
    Truncated,
    Deleted,
}

fn harm() -> impl Strategy<Value = Harm> {
    prop_oneof![
        6 => any::<(Index, Index)>().prop_map(|(which, at)| Harm::Changed(which, at)),
        3 => any::<Index>().prop_map(Harm::Unreadable),
        1 => Just(Harm::Truncated),
        1 => Just(Harm::Deleted),
    ]
}

/// Damages packs, at most once each. Returns what cannot be read, and the packs that are damaged
/// but not gone.
fn harm_packs(root: &Path, harms: &[(Index, Harm)]) -> (Vec<Copy>, Vec<ObjectId>) {
    let packs = pack_files(root);
    let harms: BTreeMap<_, _> = harms
        .iter()
        .map(|(which, harm)| (which.index(packs.len()), harm))
        .collect();
    let (mut unreadable, mut damaged) = (Vec::new(), Vec::new());
    for (which, harm) in harms {
        let (name, len, entries) = &packs[which];
        let file = path(root, *name);
        let copy = |at: &Index| (*name, *at.get(entries));
        match harm {
            Harm::Changed(which, at) => {
                let (_, entry) = copy(which);
                let within = at.index(entry.info.record_len() as usize);
                flip(root, *name, entry.offset as usize + within);
            }
            Harm::Unreadable(at) => unreadable.push(copy(at)),
            Harm::Truncated => {
                let file = fs::OpenOptions::new().write(true).open(file).unwrap();
                file.set_len(len - 1).unwrap();
            }
            Harm::Deleted => {
                fs::remove_file(file).unwrap();
                continue;
            }
        }
        let ObjectName::Pack(id) = name else {
            unreachable!()
        };
        damaged.push(*id);
    }
    damaged.sort();
    (unreadable, damaged)
}

fn copy_of(root: &Path) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, bytes) in files(root) {
        let path = dir.path().join(path.strip_prefix(root).unwrap());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    dir
}

/// All records of all packs.
fn records_of(root: &Path) -> Vec<Copy> {
    let packs = pack_files(root).into_iter();
    packs
        .flat_map(|(name, _, entries)| entries.into_iter().map(move |entry| (name, entry)))
        .collect()
}

/// Opens a repository with these records, some of which cannot be read. If `reads_alone`, a read
/// of more than one record fails, too.
fn open_harmed(
    root: &Path,
    (records, unreadable): (Vec<Copy>, Vec<Copy>),
    reads_alone: bool,
) -> Repository {
    let on_read = move |read: &Read| {
        let count = records.iter().filter(|copy| covers(read, copy)).count();
        let is_unreadable = unreadable.iter().any(|copy| covers(read, copy));
        match is_unreadable || (reads_alone && count > 1) {
            true => Reply::Fail,
            false => Reply::Content,
        }
    };
    open_with_reads(root, on_read).0
}

/// Makes these backups, some of which store everything again. A chunk with an even number is
/// stored as it is, the others compressed.
fn back_up_all(
    root: &Path,
    repository: &Repository,
    backups: &[(Vec<u64>, bool)],
) -> Vec<ObjectId> {
    let chunk = |seed: u64| match seed.is_multiple_of(2) {
        true => noise(seed, CHUNK_SIZE as usize),
        false => compressible(seed),
    };
    let back_up = |(seeds, is_again): &(Vec<u64>, bool)| {
        let chunks: Vec<_> = seeds.iter().copied().map(chunk).collect();
        match *is_again && root.join("index").exists() {
            true => back_up_without_reuse(repository, root, &chunks),
            false => back_up(repository, "", &chunks).unwrap(),
        }
    };
    backups.iter().map(back_up).collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    #[test]
    fn damage_is_reported_the_same_with_read_ahead(
        backups in vec((vec(0..12_u64, 1..8), any::<bool>()), 1..4),
        forgets_first in any::<bool>(),
        pack_chunks in 0..6_u32,
        harms in vec((any::<Index>(), harm()), 0..4),
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, pack_chunks * CHUNK_SIZE);
        let ids = back_up_all(root, &repository, &backups);
        if forgets_first && ids.len() > 1 {
            repository.forget(&ids[..1]).unwrap();
        }
        let records = records_of(root);
        let (unreadable, damaged) = harm_packs(root, &harms);
        let known = (records, unreadable);

        let ahead = verify(&open_harmed(root, known.clone(), false));
        let alone = verify(&open_harmed(root, known.clone(), true));
        prop_assert_eq!(described(&ahead), described(&alone));

        let retired = [false, true].map(|reads_alone| {
            let copy = copy_of(root);
            let repository = open_harmed(copy.path(), known.clone(), reads_alone);
            let report = retire(&repository).unwrap();
            (described(&report.verified), report.retired)
        });
        prop_assert_eq!(&retired[0], &retired[1]);
        prop_assert_eq!(&retired[0].1, &damaged);
    }
}
