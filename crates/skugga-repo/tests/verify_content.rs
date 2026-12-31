//! Verifying reads every referenced copy back and names what is damaged (repository-maintenance
//! FR-01, FR-03, FR-04).

mod common;

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use skugga_format::blob::{BlobId, BlobType};
use skugga_format::region_map::Chunk;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{LocalStorage, LockMode, LockName, ObjectKind, ObjectName, Storage};
use skugga_repo::verify::{DamagedObject, VerifyOptions, VerifyReport};
use skugga_repo::{Error, Repository};

use common::fault_storage::Op;
use common::fixture::{
    CHUNK_SIZE, back_up, back_up_without_reuse, content_of, copies_of, create, damage_copy,
    data_id, forge_backup, map_ids, noise, noise_chunks, pack_files, record_reads, region_map_of,
};
use common::hooked::open_hooked;
use common::verified::{damage, open_logged, sorted, verify};

/// Room for all blobs of a session.
const PACK_SIZE: u32 = 4 << 20;

/// A file, and the start and end of a part of it.
type Part = (ObjectName, u64, u64);

/// The parts of the packs with all copies of these blobs, sorted.
fn records_of(root: &Path, blobs: &HashSet<BlobId>) -> Vec<Part> {
    let mut records = Vec::new();
    for (name, _, entries) in pack_files(root) {
        let copies = entries.iter().filter(|e| blobs.contains(&e.info.id));
        records.extend(copies.map(|entry| {
            let start = u64::from(entry.offset);
            (name, start, start + entry.info.record_len())
        }));
    }
    records.sort();
    records
}

fn sorted_reads(reads: &[Part]) -> Vec<Part> {
    let mut reads = reads.to_vec();
    reads.sort();
    reads
}

/// Those of the records that exactly one read covers.
fn covered_once(records: &[Part], reads: &[Part]) -> Vec<Part> {
    let covers =
        |read: &Part, record: &Part| read.0 == record.0 && read.1 <= record.1 && record.2 <= read.2;
    let is_once = |record: &&Part| reads.iter().filter(|read| covers(read, record)).count() == 1;
    records.iter().filter(is_once).copied().collect()
}

#[test]
fn verify_reads_every_referenced_copy_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, PACK_SIZE);
    let chunks = noise_chunks(0..6);
    let forgotten = back_up(&repository, "", &noise_chunks(3..9)).unwrap();
    let backups = [
        back_up(&repository, "", &chunks[..3]).unwrap(),
        back_up(&repository, "", &chunks[1..5]).unwrap(),
        // With a map that is referenced twice and two copies of what it lists.
        back_up_without_reuse(&repository, root, &chunks[1..5]),
    ];
    fs::remove_file(root.join(ObjectName::Manifest(forgotten).to_string())).unwrap();
    // Chunk 5 and the map of the forgotten backup are still stored, but not referenced.
    let mut referenced: HashSet<BlobId> = chunks[..5].iter().map(|raw| data_id(raw)).collect();
    referenced.extend(backups.iter().flat_map(|id| map_ids(&repository, id)));
    let expected = records_of(root, &referenced);
    // Five chunks and two maps, of which four and one are stored twice.
    assert_eq!(expected.len(), 12);

    let (repository, faults) = open_logged(root);
    let report = verify(&repository);

    assert_eq!(damage(&report), []);
    let is_pack = |name: &ObjectName| matches!(name, ObjectName::Pack(_));
    let reads = record_reads(root, faults.reads());
    let opened = faults.log().into_iter();
    let opened = opened.filter(|op| matches!(op, Op::OpenRead(name) if is_pack(name)));
    // Once for each pack's directory, once for each map, and then once for each pack with data.
    // One pack has only a map.
    assert_eq!((pack_files(root).len(), opened.count()), (4, 4 + 3 + 3));
    // The data comes last, in the order of the offsets. `verify_joins_neighbouring_records` has
    // several reads of one pack.
    for pair in reads[3..].windows(2) {
        assert!(
            pair[0].0 != pair[1].0 || pair[0].2 <= pair[1].1,
            "{reads:?}"
        );
    }
    let maps = backups.iter().flat_map(|id| map_ids(&repository, id));
    assert_eq!(sorted_reads(&reads[..3]), records_of(root, &maps.collect()));
    // Neighbours are in the same read.
    assert_eq!(reads.len(), 3 + 3);
    assert_eq!(covered_once(&expected, &reads), expected);
    assert_eq!(report.backups, 3);
    assert_eq!(report.blobs_read, 12);
    let sizes = expected.iter().map(|(_, start, end)| end - start);
    assert_eq!(report.bytes_read, sizes.sum::<u64>());
}

#[test]
fn verify_finds_damage_in_reused_chunk() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let chunks = noise_chunks(0..3);
    let first = back_up(&repository, "", &chunks).unwrap();
    let copies = copies_of(dir.path(), data_id(&chunks[1]));
    damage_copy(dir.path(), &copies[0]);
    // It relies on the damaged chunk without reading it.
    let second = back_up(&repository, "", &noise_chunks(1..4)).unwrap();
    let unaffected = back_up(&repository, "", &noise_chunks(2..5)).unwrap();

    let report = verify(&repository);

    let pack = DamagedObject::File(copies[0].0);
    assert_eq!(damage(&report), [(pack, sorted(vec![first, second]))]);
    let error = &report.findings[0].error;
    assert!(matches!(error, Error::Corrupt { .. }), "{error:?}");
    assert_eq!(report.backups, 3, "{unaffected} is intact");
}

#[test]
fn damaged_map_affects_all_backups_that_share_it() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let chunks = noise_chunks(0..2);
    let first = back_up(&repository, "", &chunks).unwrap();
    let second = back_up(&repository, "", &chunks).unwrap();
    back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let copies = copies_of(dir.path(), map_ids(&repository, &first)[0]);
    damage_copy(dir.path(), &copies[0]);

    let report = verify(&repository);

    let pack = DamagedObject::File(copies[0].0);
    assert_eq!(damage(&report), [(pack, sorted(vec![first, second]))]);
}

/// A lost index file cannot be noticed by itself.
#[test]
fn blobs_that_no_index_lists_are_one_finding() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let first = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let index = LocalStorage::new(dir.path())
        .list(ObjectKind::Index)
        .unwrap();
    let second = back_up(&repository, "", &noise_chunks(1..5)).unwrap();
    back_up(&repository, "", &noise_chunks(3..5)).unwrap();
    fs::remove_file(dir.path().join(index[0].name.to_string())).unwrap();

    let report = verify(&repository);

    // The map of the first backup and two chunks of the second one.
    let [(object, backups)] = &damage(&report)[..] else {
        panic!("{report:?}");
    };
    assert_eq!(*backups, sorted(vec![first, second]));
    assert!(
        matches!(object, DamagedObject::UnlistedBlobs { references: 3, .. }),
        "{object:?}"
    );
}

/// The same map can describe the end of streams of different lengths, but its last chunk can
/// have only one of them.
#[test]
fn length_of_a_chunk_is_checked_for_each_reference() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let raw = noise(1, 512);
    let map = region_map_of(512, vec![Chunk::Data(data_id(&raw))]).encode();
    let mut session = repository.start_session(&Default::default()).unwrap();
    let cancel = CancelToken::default();
    session.put(BlobType::Data, &raw, &cancel).unwrap();
    let map = session.put(BlobType::Map, &map, &cancel).unwrap();
    let right = session.commit(content_of("", 512, vec![map]), &cancel);
    let right = right.unwrap();
    assert_eq!(damage(&verify(&repository)), []);

    let wrong = forge_backup(dir.path(), &repository, 1024, map);
    // One chunk is not enough for this one, so the map does not fit at all.
    let misfit = forge_backup(dir.path(), &repository, 2 * u64::from(CHUNK_SIZE), map);
    let report = verify(&repository);

    let pack = DamagedObject::File(copies_of(dir.path(), data_id(&raw))[0].0);
    let manifest = DamagedObject::File(ObjectName::Manifest(misfit));
    let expected = [(pack, vec![wrong]), (manifest, vec![misfit])];
    assert_eq!(damage(&report), expected, "{right} is intact");
}

#[test]
fn storage_that_disappears_is_not_reported_as_damage() {
    let template = tempfile::tempdir().unwrap();
    let healthy = create(template.path(), 0);
    back_up(&healthy, "", &noise_chunks(0..3)).unwrap();
    // With and without a second walk.
    for is_damaged in [false, true] {
        if is_damaged {
            let copies = copies_of(template.path(), data_id(&noise_chunks(0..1)[0]));
            damage_copy(template.path(), &copies[0]);
        }
        let (repository, faults) = open_logged(template.path());
        let opened = faults.log().len();
        assert_eq!(verify(&repository).findings.len(), usize::from(is_damaged));
        let operations = faults.log().len();

        for stop in opened..operations {
            let (repository, faults) = open_logged(template.path());
            faults.stop_after(stop);
            let result = repository.verify(&VerifyOptions::default(), &CancelToken::default());
            assert!(
                matches!(result, Err(Error::Storage { .. })),
                "{stop} of {operations}: {result:?}"
            );
        }
    }
}

/// Runs verify and calls `at` before one of the storage calls. Returns the number of calls.
fn verify_with(
    root: &Path,
    cancel: &CancelToken,
    (call, at): (usize, impl Fn() + Send + Sync + 'static),
) -> (usize, Result<VerifyReport, Error>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let repository = open_hooked(root, move |number| {
        counter.fetch_add(1, Ordering::Relaxed);
        if number == call {
            at();
        }
    });
    let result = repository.verify(&VerifyOptions::default(), cancel);
    (calls.load(Ordering::Relaxed), result)
}

// Windows refuses to rename a directory that holds open files.
/// An unmounted share can leave an empty directory at its path.
#[cfg(unix)]
#[test]
fn empty_directory_in_place_of_the_repository_is_a_storage_failure() {
    let run = |vanish_at| {
        let dir = tempfile::tempdir().unwrap();
        let (root, elsewhere) = (dir.path().join("repo"), dir.path().join("elsewhere"));
        back_up(&create(&root, 0), "", &noise_chunks(0..2)).unwrap();
        let path = root.clone();
        let vanish = move || {
            fs::rename(&path, &elsewhere).unwrap();
            fs::create_dir(&path).unwrap();
        };
        verify_with(&root, &CancelToken::default(), (vanish_at, vanish))
    };
    let (calls, result) = run(usize::MAX);
    assert_eq!(damage(&result.unwrap()), []);

    // Before the last call, the last file is already open.
    for vanish_at in 0..calls - 1 {
        let (_, result) = run(vanish_at);
        assert!(
            matches!(result, Err(Error::Storage { .. })),
            "{vanish_at} of {calls}: {result:?}"
        );
    }
}

#[test]
fn cancel_ends_verify() {
    let dir = tempfile::tempdir().unwrap();
    back_up(&create(dir.path(), 0), "", &noise_chunks(0..3)).unwrap();
    let run = |cancel_at| {
        let cancel = CancelToken::default();
        let token = cancel.clone();
        verify_with(dir.path(), &cancel, (cancel_at, move || token.cancel()))
    };
    let (calls, result) = run(usize::MAX);
    result.unwrap();

    // The last chunk takes one call to open its pack and one to read it.
    for cancel_at in 0..calls - 2 {
        let (_, result) = run(cancel_at);
        assert!(
            matches!(result, Err(Error::Cancelled)),
            "{cancel_at} of {calls}: {result:?}"
        );
    }
    // After the first chunk was opened, no other one is read.
    let (calls_until_end, _) = run(calls - 6);
    assert_eq!(calls_until_end, calls - 4);
}

#[test]
fn verify_holds_the_shared_readers_lock_and_lists_backups_first() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    back_up(&create(root, 0), "", &noise_chunks(0..1)).unwrap();

    let (repository, faults) = open_logged(root);
    let opened = faults.log().len();
    verify(&repository);
    let log = &faults.log()[opened..];
    let is_lock = |op: &Op| matches!(op, Op::Lock(LockName::Readers, LockMode::Shared));
    let locked = log.iter().position(is_lock).unwrap();
    let lists: Vec<_> = log[locked..]
        .iter()
        .filter(|op| matches!(op, Op::List(_)))
        .collect();
    let kinds = [ObjectKind::Manifest, ObjectKind::Index, ObjectKind::Pack];
    assert!(
        lists.starts_with(&kinds.map(Op::List).each_ref()),
        "{lists:?}"
    );
    assert!(!log[..locked].iter().any(|op| matches!(op, Op::List(_))));
    assert!(!log.contains(&Op::Lock(LockName::Writer, LockMode::Exclusive)));

    let storage = LocalStorage::new(root);
    let is_free = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&is_free);
    let repository = open_hooked(root, move |_| {
        let lock = storage.lock(LockName::Readers, LockMode::Exclusive);
        seen.lock().unwrap().push(lock.unwrap().is_some());
    });
    verify(&repository);
    let is_free = is_free.lock().unwrap();
    let (before, after) = is_free.split_at(locked + 1);
    assert!(before.iter().all(|free| *free), "{is_free:?}");
    assert!(!after.iter().any(|free| *free), "{is_free:?}");

    let storage = LocalStorage::new(root);
    let removing = storage.lock(LockName::Readers, LockMode::Exclusive);
    assert!(removing.unwrap().is_some_and(|_lock| {
        let result = repository_result(root);
        matches!(result, Err(Error::Locked))
    }));
}

fn repository_result(root: &Path) -> Result<VerifyReport, Error> {
    let repository = Repository::open(root).unwrap();
    repository.verify(&VerifyOptions::default(), &CancelToken::default())
}
