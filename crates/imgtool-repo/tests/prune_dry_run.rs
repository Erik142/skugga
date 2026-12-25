//! What prune reports, and a dry run that reports the same without changing anything
//! (repository-maintenance FR-24, FR-25).

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use imgtool_format::header::ObjectId;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::error::{MissingObject, Remedy};
use imgtool_repo::prune::PruneReport;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::{Error, Repository};
use tempfile::TempDir;

use common::everything::Everything;
use common::fault_storage::Op;
use common::fixture::{
    CHUNK_SIZE, back_up, copies_of, create, damage_copy, data_id, files, flip, names, noise_chunks,
    write_file,
};
use common::pruned::{Duplicated, age_tombstones, pack_ids, packs_of_chunk, prune};
use common::tombstoned::{TOMBSTONE, path, write_tombstone};
use common::verified::open_logged;

fn dry_run(repository: &Repository) -> Result<PruneReport, Error> {
    repository.prune_dry_run(&CancelToken::default())
}

/// The content and time of each file outside `locks/`.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, (SystemTime, Vec<u8>)> {
    let files = files(root).into_iter().map(|(path, bytes)| {
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        (path, (modified, bytes))
    });
    files.collect()
}

const fn only_reads(op: &Op) -> bool {
    match op {
        Op::Lock(..)
        | Op::Confirm
        | Op::LockModified
        | Op::OpenRead(_)
        | Op::Size(_)
        | Op::Read(_)
        | Op::List(_)
        | Op::ListIrregular(_)
        | Op::Len(_)
        | Op::Modified(_) => true,
        Op::CreateTmp(_)
        | Op::Write(..)
        | Op::Sync(_)
        | Op::Publish(..)
        | Op::SyncPublished(_)
        | Op::SyncNames(_)
        | Op::Remove(_) => false,
    }
}

/// Runs dry and then for real. Checks that the first changes nothing and that both report the
/// same.
fn prune_twice(root: &Path) -> PruneReport {
    let before = snapshot(root);
    let (repository, faults) = open_logged(root);
    let planned = dry_run(&repository).unwrap();
    assert!(snapshot(root) == before);
    let log = faults.log();
    assert!(log.iter().all(only_reads), "{log:?}");

    let report = prune(&repository).unwrap();

    assert_eq!(format!("{planned:?}"), format!("{report:?}"));
    report
}

/// Like [`prune_twice`] with aged tombstones, until nothing changes.
fn prune_twice_until_quiet(root: &Path) {
    for _ in 0..8 {
        let before = files(root);
        age_tombstones(root);
        prune_twice(root);
        if files(root) == before {
            return;
        }
    }
    panic!("prune does not come to an end");
}

/// The size of these packs.
fn size_of(root: &Path, packs: &[ObjectId]) -> u64 {
    let packs = packs.iter().map(|&pack| path(root, ObjectName::Pack(pack)));
    packs.map(|path| fs::metadata(path).unwrap().len()).sum()
}

/// A repository with one blob in each pack, and the packs that no backup needs since the first one
/// was forgotten.
fn with_dead_packs() -> (TempDir, Vec<ObjectId>) {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let first = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let dead = pack_ids(dir.path());
    back_up(&repository, "", &noise_chunks(3..5)).unwrap();
    repository.forget(&[first]).unwrap();
    (dir, dead)
}

#[test]
fn dry_run_changes_nothing() {
    let (dir, dead) = with_dead_packs();
    assert_eq!(prune_twice(dir.path()).retired, dead);
    age_tombstones(dir.path());
    assert_eq!(prune_twice(dir.path()).deleted, dead);
    prune_twice_until_quiet(dir.path());

    let scenario = Everything::new();
    let dir = scenario.copy();
    let report = prune_twice(dir.path());
    assert_eq!(report.deleted, scenario.expected.deleted);
    assert_eq!(report.repacked, scenario.expected.repacked);
    assert_eq!(report.retired, scenario.expected.retired);
    assert_eq!(report.damaged.len(), 1);
    prune_twice_until_quiet(dir.path());
    scenario.check(dir.path(), "after");
}

#[test]
fn dry_run_reports_the_same_damage() {
    // A copy of a chunk is bad in the packs without a tombstone, or both copies are.
    for damaged in [&[1][..], &[0, 1]] {
        let stored = Duplicated::new();
        damaged.iter().for_each(|&backup| stored.damage(backup, 1));
        let unusable = ObjectName::Tombstone(ObjectId::from_bytes([9; 16]));
        write_file(stored.root(), unusable, b"damaged");

        let report = prune_twice(stored.root());

        assert_eq!(report.unusable_tombstones[0].file, unusable);
        assert_eq!(report.damaged.len(), damaged.len(), "{report:?}");
        let is_lost = damaged.len() == 2;
        assert_eq!(!report.damaged[0].backups.is_empty(), is_lost, "{report:?}");
        prune_twice_until_quiet(stored.root());
    }
}

#[test]
fn dry_run_respects_locks_and_stops_like_prune() {
    let (dir, dead) = with_dead_packs();
    let root = dir.path();
    prune_twice(root);
    age_tombstones(root);
    let repository = Repository::open(root).unwrap();
    let reader = repository.reader().unwrap();
    let report = prune_twice(root);
    assert!(report.is_sweep_skipped);
    assert_eq!(report.deleted, []);
    drop(reader);

    let session = repository.start_session(&Default::default()).unwrap();
    let result = dry_run(&Repository::open(root).unwrap());
    assert!(matches!(result, Err(Error::Locked)), "{result:?}");
    drop(session);

    let manifest = names(root, ObjectKind::Manifest)[0];
    flip(root, manifest, 100);
    let result = dry_run(&repository);
    let Err(Error::PruneStopped { object, remedy, .. }) = result else {
        panic!("{result:?}")
    };
    assert_eq!(object, MissingObject::File(manifest));
    assert_eq!(remedy, Remedy::ForgetBackup);

    fs::remove_file(path(root, manifest)).unwrap();
    assert!(!prune_twice(root).has_backups);
    assert!(dead.iter().all(|pack| pack_ids(root).contains(pack)));
}

#[test]
fn bytes_wait_until_their_packs_are_deleted() {
    let (dir, dead) = with_dead_packs();
    let root = dir.path();
    let size = size_of(root, &dead);
    let bytes = |report: PruneReport| (report.bytes_freed, report.bytes_waiting);

    assert_eq!(bytes(prune_twice(root)), (0, size));
    assert_eq!(bytes(prune_twice(root)), (0, size));
    age_tombstones(root);
    let repository = Repository::open(root).unwrap();
    let reader = repository.reader().unwrap();
    assert_eq!(bytes(prune_twice(root)), (0, size));
    drop(reader);
    assert_eq!(bytes(prune_twice(root)), (size, 0));
    assert_eq!(bytes(prune_twice(root)), (0, 0));
}

/// It stays until the backup is forgotten, however often prune runs.
#[test]
fn pack_with_a_lost_blob_does_not_wait() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 2 * CHUNK_SIZE);
    back_up(&repository, "", &noise_chunks(0..4)).unwrap();
    let (lost, emptied) = (packs_of_chunk(root, 0), packs_of_chunk(root, 2));
    write_tombstone(root, &repository, vec![lost[0], emptied[0]]);
    let chunk = data_id(&noise_chunks(0..1)[0]);
    damage_copy(root, &copies_of(root, chunk)[0]);

    let report = prune_twice(root);

    assert_eq!(report.repacked, emptied);
    assert_eq!(report.bytes_waiting, size_of(root, &emptied));
    assert_eq!(names(root, ObjectKind::Tombstone), [TOMBSTONE]);
}
