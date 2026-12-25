//! One file that cannot be deleted does not keep the others (repository-maintenance FR-17, FR-20,
//! FR-24).

#![cfg(unix)]

mod common;

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use imgtool_format::header::ObjectId;
use imgtool_format::index::Index;
use imgtool_repo::error::StorageOp;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::{Error, Repository};

use common::fault_storage::NameLoss;
use common::fixture::{back_up, names, noise_chunks};
use common::indexes::{assert_tidy, indexes, listed_packs};
use common::pruned::{Duplicated, pack_ids, prune};
use common::tombstoned::{Damaged, TOMBSTONE, path, retire};
use common::verified::open_logged;

/// A directory in which nothing can be deleted or created until this is dropped.
struct ReadOnly(PathBuf);

impl ReadOnly {
    fn above(root: &Path, name: ObjectName) -> Self {
        let directory = path(root, name).parent().unwrap().to_owned();
        fs::set_permissions(&directory, Permissions::from_mode(0o500)).unwrap();
        Self(directory)
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        fs::set_permissions(&self.0, Permissions::from_mode(0o700)).unwrap();
    }
}

/// Those of the packs that lie in the same directory as this one.
fn beside(pack: ObjectId, packs: &[ObjectId]) -> Vec<ObjectId> {
    let mut beside = packs.to_vec();
    beside.retain(|it| it.as_bytes()[0] == pack.as_bytes()[0]);
    beside
}

#[test]
fn prune_deletes_the_others_and_goes_on() {
    for is_first in [true, false] {
        let stored = Duplicated::new();
        let root = stored.root();
        let repository = Repository::open(root).unwrap();
        let extra = back_up(&repository, "", &noise_chunks(20..22)).unwrap();
        repository.forget(&[extra]).unwrap();
        let due = &stored.packs[0];
        let stuck = if is_first {
            due[0]
        } else {
            *due.last().unwrap()
        };
        let stuck = beside(stuck, due);
        let read_only = ReadOnly::above(root, ObjectName::Pack(stuck[0]));

        let report = prune(&repository).unwrap();

        let mut deleted = due.clone();
        deleted.retain(|pack| !stuck.contains(pack));
        assert_eq!(report.deleted, deleted);
        let undeleted: Vec<_> = report.undeleted.iter().map(|it| it.file).collect();
        let expected: Vec<_> = stuck.iter().copied().map(ObjectName::Pack).collect();
        assert_eq!(undeleted, expected);
        let is_refused = |error: &Error| match error {
            Error::Storage { op, .. } => *op == StorageOp::Remove,
            _ => false,
        };
        assert!(report.undeleted.iter().all(|it| is_refused(&it.error)));
        // The cleanup and the later steps happened as well.
        assert!(!report.retired.is_empty());
        let listed = listed_packs(root, &repository);
        assert!(deleted.iter().all(|pack| !listed.contains(pack)));
        assert!(names(root, ObjectKind::Tombstone).contains(&TOMBSTONE));
        stored.assert_readable();

        drop(read_only);
        assert_eq!(prune(&repository).unwrap().deleted, stuck);
        assert!(stuck.iter().all(|pack| !pack_ids(root).contains(pack)));
        common::pruned::prune_until_quiet(root);
        assert_tidy(root, &repository);
        stored.assert_readable();
    }
}

/// The index file that lists a pack.
fn index_of(root: &Path, repository: &Repository, pack: ObjectId) -> ObjectName {
    let mut indexes = indexes(root, repository).into_iter();
    let lists = |index: Option<Index>| index.unwrap().packs().iter().any(|it| it.id() == pack);
    let (id, _) = indexes.find(|(_, index)| lists(index.clone())).unwrap();
    ObjectName::Index(id)
}

/// A file that is superseded or used up changes nothing if it stays, and the next prune tries again.
#[test]
fn index_and_tombstone_that_stay_do_no_harm() {
    for kind in [ObjectKind::Index, ObjectKind::Tombstone] {
        let stored = Duplicated::new();
        let root = stored.root();
        let (repository, faults) = open_logged(root);
        let stuck = match kind {
            ObjectKind::Tombstone => TOMBSTONE,
            _ => index_of(root, &repository, stored.packs[0][0]),
        };
        faults.fail_removal_of(stuck);

        let report = prune(&repository).unwrap();

        let undeleted: Vec<_> = report.undeleted.iter().map(|it| it.file).collect();
        assert_eq!(undeleted, [stuck]);
        assert_eq!(report.deleted, stored.packs[0]);
        // The other index, the new one, and the file.
        let files = [ObjectKind::Index, ObjectKind::Tombstone].map(|kind| names(root, kind).len());
        assert_eq!(files.iter().sum::<usize>(), 3, "{kind:?}: {files:?}");
        stored.assert_readable();

        let report = prune(&Repository::open(root).unwrap()).unwrap();
        assert!(report.undeleted.is_empty(), "{:?}", report.undeleted);
        assert_tidy(root, &repository);
        stored.assert_readable();
    }
}

#[test]
fn damaged_tombstone_that_stays_is_reported() {
    let damaged = Damaged::new();
    let (repository, faults) = open_logged(damaged.root());
    faults.fail_removal_of(TOMBSTONE);

    let report = retire(&repository).unwrap();

    assert_eq!(report.retired, [damaged.pack]);
    assert_eq!(report.deleted, []);
    let undeleted: Vec<_> = report.undeleted.iter().map(|it| it.file).collect();
    assert_eq!(undeleted, [TOMBSTONE]);
}

/// What was deleted before the failure is durable.
#[test]
fn deletions_beside_a_file_that_stays_are_durable() {
    let stored = Duplicated::new();
    let root = stored.root();
    let (repository, faults) = open_logged(root);
    let due = &stored.packs[0];
    faults.fail_removal_of(ObjectName::Pack(due[0]));

    let report = prune(&repository).unwrap();
    faults.lose_names(NameLoss::All);

    assert_eq!(report.deleted, due[1..]);
    let left = pack_ids(root);
    assert!(due[1..].iter().all(|pack| !left.contains(pack)));
    assert!(left.contains(&due[0]));
    stored.assert_readable();
}
