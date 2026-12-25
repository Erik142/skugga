//! A session that fails at any point leaves earlier backups intact (FR-11, FR-21, BR-01).

mod common;

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::header::ObjectId;
use imgtool_format::index::Index;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::error::StorageOp;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::{Error, Repository};
use tempfile::TempDir;

use common::fault_storage::{FaultStorage, Faults, Loss, NameLoss, Op};
use common::fixture::{chunk_size, packs, read_chunks, store};
use common::scenario::{NEW_CHUNKS, OPTIONS, Scenario, back_up_second, second_chunks};

/// The second session on a copy of the scenario's repository.
struct Run {
    dir: TempDir,
    repository: Repository,
    faults: Faults,
    result: Result<ObjectId, Error>,
    /// The operations of the session.
    log: Vec<Op>,
}

impl Run {
    /// `inject` gets the number of operations before the session.
    fn new(scenario: &Scenario, inject: impl FnOnce(&Faults, usize)) -> Self {
        let dir = scenario.copy();
        let storage = FaultStorage::new(dir.path());
        let faults = storage.faults();
        // A lost name is only kept by a flush of its directory.
        faults.names_need_directory_flush();
        let repository = Repository::open_in(Box::new(storage)).unwrap();
        let before = faults.log().len();
        inject(&faults, before);
        let result = back_up_second(&repository);
        let log = faults.log().split_off(before);
        Self {
            dir,
            repository,
            faults,
            result,
            log,
        }
    }

    /// A session whose storage stops after `steps` operations.
    fn stopped_after(scenario: &Scenario, steps: usize) -> Self {
        Self::new(scenario, |faults, before| faults.stop_after(before + steps))
    }

    /// The operations of a session without faults, after checking that it covers the protocol.
    fn control(scenario: &Scenario) -> Vec<Op> {
        let run = Self::new(scenario, |_, _| {});
        let id = run.result.unwrap();
        assert_eq!(scenario.check(run.dir.path(), "control"), Some(id));
        let commit = commit_step(&run.log);
        let published = |is_kind: fn(&ObjectName) -> bool| {
            let names = run.log[..commit].iter().filter_map(|op| match op {
                Op::Publish(_, name) => Some(name),
                _ => None,
            });
            names.filter(|name| is_kind(name)).count()
        };
        assert_eq!(published(|name| matches!(name, ObjectName::Pack(_))), 6);
        assert_eq!(published(|name| matches!(name, ObjectName::Index(_))), 3);
        let is_removal = |op: &Op| matches!(op, Op::Remove(ObjectName::Tmp(_)));
        assert!(run.log.iter().any(is_removal));
        assert!(run.log.len() > commit + 1, "nothing was read back");
        run.log
    }
}

/// The position of the operation that makes the backup exist.
fn commit_step(log: &[Op]) -> usize {
    let is_commit = |op: &Op| matches!(op, Op::Publish(_, ObjectName::Manifest(_)));
    log.iter().position(is_commit).unwrap()
}

/// Stops the second session after every number of operations, calls `crash`, and checks what is
/// left. The second backup must exist exactly after the step that `exists_after` picks, whatever
/// was reported.
fn sweep_crashes(exists_after: fn(&[Op]) -> usize, mut crash: impl FnMut(&Faults)) {
    let scenario = Scenario::new();
    let control = Run::control(&scenario);
    let commit = exists_after(&control);
    println!("{} operations, commit at {commit}", control.len());
    for steps in 0..=control.len() {
        let run = Run::stopped_after(&scenario, steps);
        let case = format!("stopped after {steps} operations");
        assert_eq!(run.log.len(), steps, "{case}");
        assert_eq!(run.result.is_ok(), steps == control.len(), "{case}");
        crash(&run.faults);

        let second = scenario.check(run.dir.path(), &case);

        assert_eq!(second.is_some(), steps > commit, "{case}");
        if let Ok(id) = run.result {
            assert_eq!(second, Some(id), "{case}");
        }
    }
}

#[test]
fn crash_at_every_step_keeps_earlier_backups() {
    sweep_crashes(commit_step, |_| {});
}

#[test]
fn unflushed_writes_lost_keeps_earlier_backups() {
    for loss in [Loss::Drop, Loss::Cut] {
        let mut crashes_with_loss = 0;
        sweep_crashes(commit_step, |faults| {
            crashes_with_loss += usize::from(faults.lose_unflushed(loss) > 0);
        });
        println!("{loss:?}: {crashes_with_loss} crashes lost bytes");
        assert!(crashes_with_loss > NEW_CHUNKS, "{loss:?}");
    }
}

/// The position of the flush that makes the name of the manifest durable.
fn durable_step(log: &[Op]) -> usize {
    let is_flush = |op: &Op| {
        matches!(op, Op::SyncNames(names)
            if names.iter().any(|name| matches!(name, ObjectName::Manifest(_))))
    };
    log.iter().position(is_flush).unwrap()
}

#[test]
fn lost_names_keep_earlier_backups() {
    for loss in [NameLoss::All, NameLoss::Publications] {
        sweep_crashes(durable_step, |faults| {
            faults.lose_names(loss);
            faults.lose_unflushed(Loss::Drop);
        });
    }
}

/// The number of bytes a session writes to files of one kind.
fn bytes_written(log: &[Op], kind: ObjectKind) -> u64 {
    let is_kind = |name: &ObjectName| match name {
        ObjectName::Pack(_) => kind == ObjectKind::Pack,
        ObjectName::Index(_) => kind == ObjectKind::Index,
        ObjectName::Manifest(_) => kind == ObjectKind::Manifest,
        other => panic!("a session does not write {other}"),
    };
    let ids: HashSet<_> = log
        .iter()
        .filter_map(|op| match op {
            Op::Publish(id, name) if is_kind(name) => Some(*id),
            _ => None,
        })
        .collect();
    let lens = log.iter().map(|op| match op {
        Op::Write(id, len) if ids.contains(id) => *len as u64,
        _ => 0,
    });
    lens.sum()
}

#[test]
fn full_storage_keeps_earlier_backups() {
    let scenario = Scenario::new();
    let control = Run::control(&scenario);
    for kind in [ObjectKind::Pack, ObjectKind::Index, ObjectKind::Manifest] {
        let needed = bytes_written(&control, kind);
        for room in [0, 1, needed / 3, needed / 2, needed - 1] {
            let case = format!("{kind:?}: room for {room} of {needed} bytes");
            let run = Run::new(&scenario, |faults, _| faults.full_at(kind, room));

            let is_full = matches!(run.result, Err(Error::StorageFull));
            assert!(is_full, "{case}: {:?}", run.result);
            assert_eq!(scenario.check(run.dir.path(), &case), None, "{case}");
            let healthy = Repository::open(run.dir.path()).unwrap();
            scenario.check_new_session(&healthy, run.dir.path(), &case);
        }
        // The control: with one more byte there is no failure.
        let run = Run::new(&scenario, |faults, _| faults.full_at(kind, needed));
        assert!(run.result.is_ok(), "{kind:?}: {:?}", run.result);
    }
}

/// What a failure of this operation is reported as.
fn reported_as(op: &Op) -> StorageOp {
    match op {
        Op::Lock(..) => StorageOp::Lock,
        Op::Confirm => StorageOp::ConfirmLock,
        Op::CreateTmp(_) => StorageOp::CreateTmp,
        Op::Write(..) => StorageOp::Write,
        Op::Sync(_) | Op::SyncPublished(_) | Op::SyncNames(_) => StorageOp::Flush,
        Op::Publish(..) => StorageOp::Publish,
        Op::OpenRead(_) => StorageOp::OpenRead,
        Op::Read(_) => StorageOp::Read,
        // Only listed in order to remove what is there.
        Op::List(ObjectKind::Tmp) => StorageOp::Remove,
        Op::List(_) | Op::ListIrregular(_) => StorageOp::List,
        Op::Size(_) | Op::Len(_) => StorageOp::Len,
        Op::Modified(_) | Op::LockModified => StorageOp::Modified,
        Op::Remove(_) => StorageOp::Remove,
    }
}

#[test]
fn lost_storage_keeps_earlier_backups() {
    let scenario = Scenario::new();
    let control = Run::control(&scenario);
    let commit = commit_step(&control);
    for (steps, failed) in control.iter().enumerate() {
        let run = Run::stopped_after(&scenario, steps);
        let case = format!("lost after {steps} operations");
        let (created, result) = match run.result {
            Err(Error::Unverified { backup, source }) => (Some(backup), Err(*source)),
            result => (None, result),
        };
        match result {
            Err(Error::Storage { op, .. }) => assert_eq!(op, reported_as(failed), "{case}"),
            other => panic!("{case}: {other:?}"),
        }

        run.faults.recover();

        let second = scenario.check(run.dir.path(), &case);
        assert_eq!(second.is_some(), steps > commit, "{case}");
        assert_eq!(
            created, second,
            "{case}: the error tells whether there is a backup"
        );
        // The program that lost the storage can go on using it.
        scenario.check_new_session(&run.repository, run.dir.path(), &case);
    }
}

#[test]
fn failed_flush_of_the_manifest_does_not_deny_the_backup() {
    let scenario = Scenario::new();
    let control = Run::control(&scenario);
    let commit = commit_step(&control);
    let flush = &control[commit + 1];
    assert!(matches!(flush, Op::SyncPublished(ObjectName::Manifest(_))));

    let run = Run::stopped_after(&scenario, commit + 1);

    let Err(Error::Unverified { backup, source }) = run.result else {
        panic!("expected Unverified, got {:?}", run.result);
    };
    let flush_failed = |error: &Error| {
        let op = StorageOp::Flush;
        matches!(error, Error::Storage { op: failed, .. } if *failed == op)
    };
    assert!(flush_failed(&source), "{source:?}");
    let listed = scenario.check(run.dir.path(), "manifest not flushed");
    assert_eq!(listed, Some(backup));
}

/// The data blobs listed in the index file that `op` publishes.
fn indexed_data(root: &Path, op: &Op, repository: ObjectId) -> Vec<BlobId> {
    let Op::Publish(_, name @ ObjectName::Index(id)) = op else {
        panic!("{op:?}");
    };
    let file = fs::read(root.join(name.to_string())).unwrap();
    let index = Index::parse(&file, repository, *id, chunk_size()).unwrap();
    let entries = index.packs().iter().flat_map(|pack| pack.entries());
    let data = entries.filter(|entry| entry.info.blob_type == BlobType::Data);
    data.map(|entry| entry.info.id).collect()
}

#[test]
fn reuses_indexed_packs_after_interruption() {
    let scenario = Scenario::new();
    let control = Run::control(&scenario);
    let is_index = |op: &Op| matches!(op, Op::Publish(_, ObjectName::Index(_)));
    let first_index = control.iter().position(is_index).unwrap();
    let run = Run::stopped_after(&scenario, first_index + 1);
    assert!(run.result.is_err());
    let root = run.dir.path();
    let indexed = indexed_data(root, &run.log[first_index], run.repository.id());
    assert_eq!(indexed.len(), 4, "two packs of two chunks");
    drop(run.repository);

    let repository = Repository::open(root).unwrap();
    let mut session = repository.start_session(&OPTIONS).unwrap();
    let content = store(&mut session, "second", &second_chunks()).unwrap();
    let new = session.report().new_data_blobs;
    let id = session.commit(content, &CancelToken::default()).unwrap();

    assert_eq!(new as usize, NEW_CHUNKS - indexed.len());
    let entries = packs(root).into_iter().flat_map(|(_, entries)| entries);
    let stored: Vec<_> = entries.map(|entry| entry.info.id).collect();
    for blob in &indexed {
        let copies = stored.iter().filter(|id| *id == blob).count();
        assert_eq!(copies, 1, "{blob}");
    }
    assert_eq!(scenario.check(root, "after the reuse"), Some(id));
    assert_eq!(read_chunks(&repository, &id).unwrap(), second_chunks());
}
