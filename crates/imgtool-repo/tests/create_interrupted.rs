//! Creation that stops half-way leaves no repository (FR-01).

mod common;

use imgtool_repo::storage::{LockMode, LockName, ObjectName};
use imgtool_repo::{CreateOptions, Error, Repository};

use common::fault_storage::{FaultStorage, Op};

/// The storage operations of a creation that is not interrupted.
fn creation_steps() -> Vec<Op> {
    let dir = tempfile::tempdir().unwrap();
    let storage = FaultStorage::new(dir.path());
    let faults = storage.faults();
    Repository::create_in(Box::new(storage), &CreateOptions::default()).unwrap();
    faults.log()
}

/// Creates a repository in storage that stops after `steps` operations, then opens the directory.
fn open_after_stop(steps: usize) -> (Result<Repository, Error>, Result<Repository, Error>) {
    let dir = tempfile::tempdir().unwrap();
    let storage = FaultStorage::new(dir.path());
    let faults = storage.faults();
    faults.stop_after(steps);
    let created = Repository::create_in(Box::new(storage), &CreateOptions::default());
    assert_eq!(faults.log().len(), steps);
    (created, Repository::open(dir.path()))
}

#[test]
fn interrupted_create_is_not_a_repository() {
    let steps = creation_steps();
    let publish = steps
        .iter()
        .position(|op| matches!(op, Op::Publish(_, ObjectName::Config)))
        .unwrap();
    let before = &steps[..publish];
    assert!(before.contains(&Op::Lock(LockName::Writer, LockMode::Exclusive)));
    assert!(before.contains(&Op::Len(ObjectName::Config)));

    // Stopping after `publish` operations performs everything up to, but not, the publish.
    let swept = 0..=publish;
    assert!(swept.clone().count() > 1);
    for n in swept {
        let (created, opened) = open_after_stop(n);
        assert!(
            matches!(created, Err(Error::Storage { .. })),
            "step {n}: {created:?}"
        );
        assert!(
            matches!(opened, Err(Error::NotARepository)),
            "step {n}: {opened:?}"
        );
    }

    // The control: one step further publishes, so the sweep ended at the right place.
    assert_eq!(
        steps[publish + 1..],
        [
            Op::SyncPublished(ObjectName::Config),
            Op::SyncNames(vec![ObjectName::Config]),
        ]
    );
    let (created, opened) = open_after_stop(publish + 1);
    assert!(matches!(created, Err(Error::Storage { .. })), "{created:?}");
    opened.unwrap();
    let (created, opened) = open_after_stop(steps.len());
    assert_eq!(opened.unwrap().id(), created.unwrap().id());
}
