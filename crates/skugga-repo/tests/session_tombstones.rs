//! Which stored blobs a session reuses while there are tombstones (repository-maintenance FR-09,
//! FR-29).

mod common;

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicUsize, Ordering};

use skugga_format::blob::BlobType;
use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::MissingObject;
use skugga_repo::session::{Session, SessionOptions};
use skugga_repo::storage::{ObjectKind, ObjectName};
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use common::fault_storage::{Faults, Op};
use common::fixture::{
    back_up, back_up_without_reuse, content, copies_of, create, damage_copy, data_id, flip,
    map_ids, names, noise_chunks, raise_version, read_chunks, store,
};
use common::tombstoned::{TOMBSTONE, pack_of, write_tombstone};
use common::verified::open_logged;

fn start(repository: &Repository) -> Session<'_> {
    let options = SessionOptions::default();
    repository.start_session(&options).unwrap()
}

fn pack_reads(faults: &Faults) -> usize {
    let reads = faults.reads().into_iter();
    reads
        .filter(|(name, ..)| matches!(name, ObjectName::Pack(_)))
        .count()
}

#[test]
fn blob_that_is_only_in_a_retired_pack_is_stored_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let chunks = noise_chunks(0..3);
    let first = back_up(&repository, "", &chunks).unwrap();
    let map = map_ids(&repository, &first)[0];
    let retired = data_id(&chunks[1]);
    write_tombstone(
        root,
        &repository,
        vec![pack_of(root, retired), pack_of(root, map)],
    );

    let (repository, faults) = open_logged(root);
    let mut session = start(&repository);
    assert_eq!(session.unusable_tombstones().len(), 0);
    assert!(!session.stored_before(&retired).unwrap());
    assert!(!session.contains(&retired).unwrap());
    assert!(session.stored_before(&data_id(&chunks[0])).unwrap());
    let content = store(&mut session, "", &chunks).unwrap();
    assert!(session.contains(&retired).unwrap());
    assert!(!session.stored_before(&retired).unwrap());
    let report = session.report();
    assert_eq!((report.new_data_blobs, report.new_map_blobs), (1, 1));
    assert_eq!(pack_reads(&faults), 0, "nothing is in doubt");
    let second = session.commit(content, &CancelToken::default()).unwrap();

    for backup in [first, second] {
        assert!(read_chunks(&repository, &backup).unwrap() == chunks);
    }
    // Now each blob has a copy that may be used.
    assert_eq!(copies_of(root, retired).len(), 2);
    let mut session = start(&repository);
    store(&mut session, "", &chunks).unwrap();
    assert_eq!(session.report().stored_bytes, 0);
}

/// A caller that does not ask must not rely on what is about to be deleted.
#[test]
fn commit_does_not_accept_a_blob_in_a_retired_pack() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let chunks = noise_chunks(0..2);
    let backup = back_up(&repository, "", &chunks).unwrap();
    let map = map_ids(&repository, &backup)[0];
    let retired = data_id(&chunks[1]);
    write_tombstone(dir.path(), &repository, vec![pack_of(dir.path(), retired)]);

    let result = start(&repository).commit(content("", 2, map), &CancelToken::default());

    let missing = MissingObject::Blob(retired);
    let is_refused = matches!(result, Err(Error::Missing { object }) if object == missing);
    assert!(is_refused, "{result:?}");
}

/// A repository with one blob in each pack, whose only tombstone will be unusable. Chunk 1 and the
/// map are damaged. Chunk 2 has two copies, of which the first one is damaged.
struct InDoubt {
    dir: TempDir,
    chunks: Vec<Vec<u8>>,
}

impl InDoubt {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, 0);
        let chunks = noise_chunks(0..4);
        let backup = back_up(&repository, "", &chunks).unwrap();
        back_up_without_reuse(&repository, root, &chunks[2..3]);
        damage_copy(root, &copies_of(root, data_id(&chunks[1]))[0]);
        damage_copy(root, &copies_of(root, map_ids(&repository, &backup)[0])[0]);
        damage_copy(root, &copies_of(root, data_id(&chunks[2]))[0]);
        write_tombstone(root, &repository, vec![]);
        Self { dir, chunks }
    }

    fn open(&self, unreadable: bool) -> (Repository, Faults) {
        let (repository, faults) = open_logged(self.dir.path());
        if unreadable {
            faults.fail_reads_of(TOMBSTONE);
        }
        (repository, faults)
    }
}

#[test]
fn stored_blobs_are_checked_while_a_tombstone_is_unusable() {
    for unreadable in [false, true] {
        let doubt = InDoubt::new();
        let (root, chunks) = (doubt.dir.path(), &doubt.chunks);
        if !unreadable {
            flip(root, TOMBSTONE, 70);
        }
        let (repository, faults) = doubt.open(unreadable);
        let mut session = start(&repository);
        let [tombstone] = session.unusable_tombstones() else {
            panic!("{:?}", session.unusable_tombstones());
        };
        assert_eq!(tombstone.file, TOMBSTONE);
        let is_damaged = matches!(tombstone.error, Error::Corrupt { .. });
        assert_eq!(is_damaged, !unreadable, "{:?}", tombstone.error);
        assert_eq!(pack_reads(&faults), 0, "only what is reused is read");

        let ids: Vec<_> = chunks.iter().map(|raw| data_id(raw)).collect();
        for _ in 0..2 {
            let reused = ids.iter().map(|id| session.stored_before(id).unwrap());
            assert!(reused.eq([true, false, true, true]));
            let stored = ids.iter().map(|id| session.contains(id).unwrap());
            assert!(stored.eq([true, false, true, true]));
        }
        let content = store(&mut session, "", chunks).unwrap();

        let report = session.report();
        assert_eq!((report.new_data_blobs, report.new_map_blobs), (1, 1));
        // The four chunks and the map once each. For chunk 2, both copies or only the good one.
        let reads = pack_reads(&faults);
        assert!((5..=6).contains(&reads), "{reads}");
        let backup = session.commit(content, &CancelToken::default()).unwrap();
        assert!(read_chunks(&repository, &backup).unwrap() == *chunks);
    }
}

/// Maps are the exception: the commit needs them, so a bad one has to be noticed before.
#[test]
fn only_maps_are_read_without_an_unusable_tombstone() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let chunks = noise_chunks(0..3);
    back_up(&repository, "", &chunks).unwrap();
    for with_tombstone in [false, true] {
        if with_tombstone {
            write_tombstone(dir.path(), &repository, vec![ObjectId::from_bytes([1; 16])]);
        }
        let (repository, faults) = open_logged(dir.path());
        let mut session = start(&repository);

        store(&mut session, "", &chunks).unwrap();

        assert_eq!(session.report().stored_bytes, 0);
        assert_eq!(pack_reads(&faults), 1);
    }
}

/// Asks for a chunk while the storage disappears after `steps` steps of the check. Returns whether
/// the check needed no more steps.
fn check_interrupted(doubt: &InDoubt, chunk: usize, steps: usize) -> bool {
    let id = data_id(&doubt.chunks[chunk]);
    let (repository, faults) = doubt.open(false);
    let mut session = start(&repository);
    faults.stop_after(faults.log().len() + steps);
    let result = session.stored_before(&id);
    if result.is_ok() {
        return true;
    }
    let is_gone = matches!(result, Err(Error::Storage { .. }));
    assert!(is_gone, "{steps}: {result:?}");

    // It stays ended although the storage is back.
    faults.recover();
    let cancel = CancelToken::default();
    let raw = &doubt.chunks[3];
    let ended = [
        session.contains(&id).map(drop),
        session.stored_before(&id).map(drop),
        session.put(BlobType::Data, raw, &cancel).map(drop),
        session.put(BlobType::Data, b"new", &cancel).map(drop),
    ];
    let is_ended = |result: &Result<(), Error>| matches!(result, Err(Error::SessionEnded));
    assert!(ended.iter().all(is_ended), "{ended:?}");
    let is_write = |op: &Op| matches!(op, Op::CreateTmp(_) | Op::Publish(..));
    assert!(!faults.log().iter().any(is_write));
    false
}

#[test]
fn storage_that_disappears_during_a_check_ends_the_session() {
    let doubt = InDoubt::new();
    flip(doubt.dir.path(), TOMBSTONE, 70);
    // The first one is intact, the second one is not.
    for chunk in [0, 1] {
        let steps = (0..).find(|&steps| check_interrupted(&doubt, chunk, steps));
        assert!(steps >= Some(2), "opening and reading the pack: {steps:?}");
    }
}

/// What it lists may be about to be deleted, and this version cannot tell.
#[test]
fn tombstone_of_a_newer_version_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let chunks = noise_chunks(0..1);
    back_up(&repository, "", &chunks).unwrap();
    write_tombstone(dir.path(), &repository, vec![]);
    raise_version(&dir.path().join(TOMBSTONE.to_string()), 8);

    let result = back_up(&repository, "", &chunks);

    let is_refused = matches!(result, Err(Error::Unsupported { .. }));
    assert!(is_refused, "{result:?}");
    assert_eq!(names(dir.path(), ObjectKind::Manifest).len(), 1);
    drop(repository.reader().unwrap());
}

// Windows refuses to rename a directory that holds open files.
/// Starts a session. An empty directory takes the place of the repository before call
/// `vanish_at` of the storage. Also returns the number of calls.
#[cfg(unix)]
fn start_while_vanishing(vanish_at: usize) -> (usize, Result<(), Error>) {
    let dir = tempfile::tempdir().unwrap();
    let (root, elsewhere) = (dir.path().join("repo"), dir.path().join("elsewhere"));
    back_up(&create(&root, 0), "", &noise_chunks(0..1)).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let path = root.clone();
    let repository = common::hooked::open_hooked(&root, move |number| {
        counter.fetch_add(1, Ordering::Relaxed);
        if number == vanish_at {
            fs::rename(&path, &elsewhere).unwrap();
            fs::create_dir(&path).unwrap();
        }
    });
    let options = SessionOptions::default();
    let result = repository.start_session(&options).map(drop);
    (calls.load(Ordering::Relaxed), result)
}

// Windows refuses to rename a directory that holds open files.
/// Without this check, no tombstone would look like nothing to be careful about.
#[cfg(unix)]
#[test]
fn repository_that_vanishes_while_a_session_starts_is_noticed() {
    let (calls, result) = start_while_vanishing(usize::MAX);
    result.unwrap();
    // The last two calls read a file that is already open.
    for vanish_at in 0..calls - 2 {
        let (_, result) = start_while_vanishing(vanish_at);
        let is_noticed = matches!(result, Err(Error::Storage { .. }));
        assert!(is_noticed, "{vanish_at} of {calls}: {result:?}");
    }
}
