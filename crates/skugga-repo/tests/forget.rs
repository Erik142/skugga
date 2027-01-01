//! Forgetting backups deletes exactly their manifests (repository-maintenance FR-10 to FR-13).

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use skugga_format::header::ObjectId;
use skugga_repo::error::StorageOp;
use skugga_repo::storage::{LockMode, LockName, ObjectKind, ObjectName};
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use common::fault_storage::{Loss, NameLoss, Op};
use common::fixture::{
    CHUNK_SIZE, SECTOR_SIZE, TABLE_SECTORS, back_up, backup_ids, create, files, flip, names,
    noise_chunks, raise_version, read_chunks,
};
use common::verified::{open_logged, sorted};

/// The chunks of three backups that share some.
fn chunks() -> [Vec<Vec<u8>>; 3] {
    [0..3, 1..4, 2..5].map(noise_chunks)
}

fn repository_with_three_backups() -> (TempDir, [ObjectId; 3]) {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let ids = chunks().map(|chunks| back_up(&repository, "", &chunks).unwrap());
    (dir, ids)
}

fn path(root: &Path, id: ObjectId) -> PathBuf {
    root.join(ObjectName::Manifest(id).to_string())
}

#[test]
fn forget_deletes_only_chosen_manifests() {
    let (dir, [first, second, third]) = repository_with_three_backups();
    let mut expected = files(dir.path());
    assert!(expected.remove(&path(dir.path(), second)).is_some());
    let repository = Repository::open(dir.path()).unwrap();

    repository.forget(&[second]).unwrap();

    assert!(files(dir.path()) == expected);
    assert_eq!(backup_ids(&repository), sorted(vec![first, third]));
    let [first_chunks, _, third_chunks] = chunks();
    assert!(read_chunks(&repository, &first).unwrap() == first_chunks);
    assert!(read_chunks(&repository, &third).unwrap() == third_chunks);
}

/// An ambiguous prefix cannot be given here; the command line refuses it.
#[test]
fn forget_with_unknown_id_deletes_nothing() {
    let (dir, ids) = repository_with_three_backups();
    let before = files(dir.path());
    let repository = Repository::open(dir.path()).unwrap();
    let unknown = ObjectId::from_bytes([1; 16]);
    for chosen in [[ids[0], unknown], [unknown, ids[0]]] {
        let result = repository.forget(&chosen);
        let is_refused = matches!(result, Err(Error::InvalidArgument { .. }));
        assert!(is_refused, "{result:?}");
        assert!(files(dir.path()) == before);
    }
    assert_eq!(backup_ids(&repository), sorted(ids.to_vec()));
}

/// Nothing is deleted, not even the damaged backup if it is chosen too.
fn assert_refused(
    (root, repository): (&Path, &Repository),
    [damaged, refused]: [ObjectId; 2],
    is_expected: fn(&Error) -> bool,
) {
    let before = files(root);
    for chosen in [&[refused][..], &[damaged, refused]] {
        let error = repository.forget(chosen).unwrap_err();
        assert!(is_expected(&error), "{error:?}");
        assert!(files(root) == before);
    }
}

#[test]
fn forget_removes_damaged_manifest() {
    let (dir, [damaged, _, unreadable]) = repository_with_three_backups();
    flip(dir.path(), ObjectName::Manifest(damaged), 100);
    let (repository, faults) = open_logged(dir.path());
    faults.fail_reads_of(ObjectName::Manifest(unreadable));
    let at = (dir.path(), &repository);
    assert_refused(at, [damaged, unreadable], |error| {
        let op = StorageOp::Read;
        matches!(error, Error::Storage { op: failed, .. } if *failed == op)
    });

    repository.forget(&[damaged]).unwrap();

    let left = names(dir.path(), ObjectKind::Manifest);
    assert_eq!(left.len(), 2);
    assert!(!left.contains(&ObjectName::Manifest(damaged)));
}

#[test]
fn forget_refuses_beside_a_newer_manifest() {
    let (dir, [damaged, newer, intact]) = repository_with_three_backups();
    flip(dir.path(), ObjectName::Manifest(damaged), 100);
    raise_version(&path(dir.path(), newer), 8);
    let repository = Repository::open(dir.path()).unwrap();
    let at = (dir.path(), &repository);
    let is_unsupported = |error: &Error| matches!(error, Error::Unsupported { .. });
    assert_refused(at, [damaged, newer], is_unsupported);
    assert_refused(at, [damaged, intact], is_unsupported);
    assert!(is_unsupported(&repository.forget(&[damaged]).unwrap_err()));
}

#[test]
fn id_given_twice_counts_once() {
    let (dir, [first, second, third]) = repository_with_three_backups();
    let repository = Repository::open(dir.path()).unwrap();

    repository.forget(&[first, second, first]).unwrap();

    assert_eq!(backup_ids(&repository), [third]);
}

#[test]
fn forget_is_refused_while_the_repository_is_used() {
    let (dir, ids) = repository_with_three_backups();
    let before = files(dir.path());
    let other = Repository::open(dir.path()).unwrap();
    let repository = Repository::open(dir.path()).unwrap();
    let expect_locked = |case: &str| {
        let start = Instant::now();
        let result = repository.forget(&ids[..1]);
        assert!(matches!(result, Err(Error::Locked)), "{case}: {result:?}");
        assert!(start.elapsed() < Duration::from_secs(1), "{case}");
        assert!(files(dir.path()) == before, "{case}");
    };

    let reader = other.reader().unwrap();
    expect_locked("reader");
    drop(reader);
    let session = other.start_session(&Default::default()).unwrap();
    expect_locked("session");
    drop(session);

    repository.forget(&ids[..1]).unwrap();
}

#[test]
fn forget_is_refused_on_a_newer_minor_version() {
    let (dir, ids) = repository_with_three_backups();
    raise_version(&dir.path().join("repo.cfg"), 10);
    let before = files(dir.path());

    let result = Repository::open(dir.path()).unwrap().forget(&ids);

    let is_refused = matches!(result, Err(Error::Unsupported { .. }));
    assert!(is_refused, "{result:?}");
    assert!(files(dir.path()) == before);
}

/// The presence of the repository is checked again under the locks, and both locks are confirmed
/// right before each removal.
#[test]
fn everything_is_checked_before_the_first_removal() {
    let (dir, ids) = repository_with_three_backups();
    let (repository, faults) = open_logged(dir.path());
    let opened = faults.log().len();

    repository.forget(&ids[..2]).unwrap();

    let log = faults.log().split_off(opened);
    let position = |wanted: &dyn Fn(&Op) -> bool| log.iter().position(wanted).unwrap();
    let writer = position(&|op| *op == Op::Lock(LockName::Writer, LockMode::Exclusive));
    let readers = position(&|op| *op == Op::Lock(LockName::Readers, LockMode::Exclusive));
    assert!(writer < readers);
    let confirmed = position(&|op| *op == Op::Confirm);
    let removed = position(&|op| matches!(op, Op::Remove(_)));
    assert!(log[readers..confirmed].contains(&Op::OpenRead(ObjectName::Config)));
    let read = log.iter().rposition(|op| matches!(op, Op::OpenRead(_)));
    assert!(read.unwrap() < confirmed && confirmed < removed, "{log:?}");
    let mut chosen = ids[..2].to_vec();
    chosen.sort();
    let chosen: Vec<_> = chosen.into_iter().map(ObjectName::Manifest).collect();
    let steps = chosen.iter().copied();
    let steps = steps.flat_map(|name| [Op::Confirm, Op::Confirm, Op::Remove(name)]);
    let mut expected: Vec<_> = steps.collect();
    expected.push(Op::SyncNames(chosen));
    assert_eq!(log[confirmed..], expected);

    let (repository, faults) = open_logged(dir.path());
    faults.fail_confirm();
    let result = repository.forget(&ids[2..]);
    let op = StorageOp::ConfirmLock;
    let is_lost = matches!(result, Err(Error::Storage { op: failed, .. }) if failed == op);
    assert!(is_lost, "{result:?}");
    assert_eq!(backup_ids(&repository), ids[2..]);
}

/// Which of these backups have no manifest.
fn gone(root: &Path, ids: &[ObjectId]) -> Vec<ObjectId> {
    let ids = ids.iter().copied();
    ids.filter(|id| !path(root, *id).exists()).collect()
}

/// Forgets backups with a storage that stops after a number of operations, and then loses names.
/// Returns how many operations there were and whether only some backups were deleted.
fn forget_interrupted(
    root: &Path,
    chosen: &[ObjectId],
    (steps, loss): (usize, Option<NameLoss>),
) -> (usize, bool) {
    let case = format!("stopped after {steps}, {loss:?}");
    let (repository, faults) = open_logged(root);
    let opened = faults.log().len();
    faults.stop_after(opened.saturating_add(steps));
    let result = repository.forget(chosen);
    let removed = gone(root, chosen);
    loss.map(|loss| faults.lose_names(loss));
    let is_partly = matches!(result, Err(Error::PartlyForgotten { .. }));
    match result {
        // Success means that no loss brings them back.
        Ok(()) => assert_eq!(gone(root, chosen), chosen, "{case}"),
        Err(Error::PartlyForgotten { forgotten, source }) => {
            assert_eq!(sorted(forgotten), sorted(removed), "{case}");
            assert!(matches!(*source, Error::Storage { .. }), "{case}");
        }
        Err(Error::Storage { .. }) => assert_eq!(removed, [], "{case}"),
        Err(error) => panic!("{case}: {error:?}"),
    }
    (faults.log().len() - opened, is_partly)
}

#[test]
fn interrupted_forget_deletes_only_chosen_manifests() {
    let (dir, ids) = repository_with_three_backups();
    let root = dir.path();
    let before = files(root);
    let (chosen, kept) = (&ids[..2], ids[2]);
    let restore = || {
        let files = before.iter();
        files.for_each(|(path, bytes)| fs::write(path, bytes).unwrap());
    };
    let (operations, _) = forget_interrupted(root, chosen, (usize::MAX, None));
    let losses = [None, Some(NameLoss::All), Some(NameLoss::Publications)];
    let mut partly = 0;
    for (steps, loss) in (0..=operations).flat_map(|n| losses.map(|loss| (n, loss))) {
        restore();
        let (done, is_partly) = forget_interrupted(root, chosen, (steps, loss));
        assert_eq!(done, steps);
        partly += usize::from(is_partly);

        let mut expected = before.clone();
        gone(root, chosen).into_iter().for_each(|id| {
            expected.remove(&path(root, id));
        });
        assert!(files(root) == expected, "{steps} of {operations}, {loss:?}");
        let healthy = Repository::open(root).unwrap();
        assert!(read_chunks(&healthy, &kept).unwrap() == chunks()[2]);
    }
    // Before each check of a lock for the second removal, before that and before the flush.
    assert_eq!(partly, 4 * losses.len());
}

/// The commit of the second backup made no names durable but that of its manifest.
#[test]
fn power_loss_after_forget_keeps_the_newest_backup() {
    for loss in [NameLoss::All, NameLoss::Publications] {
        let dir = tempfile::tempdir().unwrap();
        create(dir.path(), 0);
        let (repository, faults) = open_logged(dir.path());
        let first = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
        faults.settle();
        let second = back_up(&repository, "", &noise_chunks(2..6)).unwrap();
        repository.forget(&[first]).unwrap();

        faults.lose_names(loss);
        faults.lose_unflushed(Loss::Drop);

        let repository = Repository::open(dir.path()).unwrap();
        assert_eq!(backup_ids(&repository), [second], "{loss:?}");
        let chunks = read_chunks(&repository, &second);
        assert!(chunks.unwrap() == noise_chunks(2..6), "{loss:?}");
    }
}

#[test]
fn list_gives_the_size_of_the_disk_without_reading_again() {
    let (dir, _) = repository_with_three_backups();
    let repository = Repository::open(dir.path()).unwrap();

    let list = repository.backups().unwrap();

    let tables = TABLE_SECTORS * u64::from(SECTOR_SIZE);
    let size = 3 * u64::from(CHUNK_SIZE) + tables;
    assert!(list.valid.iter().all(|backup| backup.disk_bytes == size));
}
