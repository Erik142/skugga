//! Locks and shares that a server gives up while somebody relies on them (windows-storage FR-09,
//! FR-22, BR-03).
//!
//! On a share of the same computer, the lock of a closed file stays until its holder drops the
//! handle. That others get it before is therefore only shown with fakes.

mod common;
#[cfg(windows)]
#[path = "common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::{Interrupted, StorageOp};
use skugga_repo::prune::PruneReport;
use skugga_repo::storage::{LockName, ObjectKind, ObjectName};
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use common::fault_storage::{Faults, Op};
use common::fixture::{
    back_up, backup_ids, create, names, noise_chunks, read_chunks, store, write_file,
};
use common::pruned::{age_tombstones, copy_repository, pack_ids, prune, prune_reporting};
use common::scenario::OPTIONS;
use common::tombstoned::{Damaged, TOMBSTONE, path, retire, retire_reporting, write_tombstone};
use common::verified::{deletions, open_logged, sorted, verify};

/// How long the lock of a dropped handle may stay on a share.
const FREE_LIMIT: Duration = Duration::from_secs(5);

/// Repeats what is refused with `Locked`, for a limited time.
fn once_free<T>(run: impl Fn() -> Result<T, Error>) -> Result<T, Error> {
    let start = Instant::now();
    loop {
        match run() {
            Err(Error::Locked) if cfg!(windows) && start.elapsed() < FREE_LIMIT => {
                thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// Whether an operation ended because a lock was lost.
fn is_lost_lock(error: &Error) -> bool {
    let op = StorageOp::ConfirmLock;
    matches!(error, Error::Storage { op: failed, .. } if *failed == op)
}

/// Loses a lock when `operations` operations were done.
fn lose_after(operations: usize, lock: LockName) -> impl FnOnce(&Faults) {
    move |faults| {
        let other = faults.clone();
        faults.call_after(operations, move || other.lose_lock(lock));
    }
}

type Stopped = Interrupted<PruneReport>;

/// Three backups to forget and one to keep, and ten packs of older backups that can be deleted. Two
/// index files and two tombstones list those, and nothing else.
struct Aged {
    template: TempDir,
    kept: ObjectId,
    chosen: Vec<ObjectId>,
    /// In ascending order.
    dead: Vec<ObjectId>,
}

/// One of the two operations that delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Deleting {
    Forget,
    Prune,
}

const DELETING: [Deleting; 2] = [Deleting::Forget, Deleting::Prune];
const LOCKS: [LockName; 2] = [LockName::Writer, LockName::Readers];

impl Aged {
    fn new() -> Self {
        let template = tempfile::tempdir().unwrap();
        let root = template.path();
        let repository = create(root, 0);
        // Four chunks and their map for each, in packs of their own.
        let old = [10..14, 14..18].map(|it| back_up(&repository, "", &noise_chunks(it)).unwrap());
        let dead = pack_ids(root);
        assert_eq!(dead.len(), 10);
        let kept = back_up(&repository, "", &Self::chunks(0)).unwrap();
        let chosen = (1..4).map(|number| back_up(&repository, "", &Self::chunks(number)).unwrap());
        let chosen = sorted(chosen.collect());
        repository.forget(&old).unwrap();
        assert_eq!(prune(&repository).unwrap().retired, dead);
        write_tombstone(root, &repository, dead.clone());
        age_tombstones(root);
        Self {
            template,
            kept,
            chosen,
            dead,
        }
    }

    fn chunks(number: u64) -> Vec<Vec<u8>> {
        noise_chunks(number..number + 2)
    }

    fn copy(&self) -> TempDir {
        copy_repository(self.template.path())
    }

    /// Forgets those of the chosen backups that are left, or prunes.
    fn run(&self, deleting: Deleting, repository: &Repository) -> Result<(), Stopped> {
        match deleting {
            Deleting::Forget => {
                let mut left = backup_ids(repository);
                left.retain(|id| *id != self.kept);
                Ok(repository.forget(&left)?)
            }
            Deleting::Prune => prune_reporting(repository).map(drop),
        }
    }

    /// The operations of a run that nothing disturbs, and the positions of the deletions.
    fn control(&self, deleting: Deleting) -> (Vec<Op>, Vec<usize>) {
        let dir = self.copy();
        let (repository, faults) = open_logged(dir.path());
        self.run(deleting, &repository).unwrap();
        let log = faults.log();
        let deletions = deletions(&log).collect();
        (log, deletions)
    }

    /// Checks that every backup which is still listed has its full content.
    fn check_backups(&self, root: &Path, expected: usize, case: &str) {
        let repository = Repository::open(root).unwrap();
        let backups = backup_ids(&repository);
        assert_eq!(backups.len(), expected, "{case}");
        assert!(backups.contains(&self.kept), "{case}");
        let findings = verify(&repository).findings;
        let damaged: Vec<_> = findings.iter().filter(|it| it.is_damage).collect();
        assert!(damaged.is_empty(), "{case}: {damaged:?}");
        assert!(read_chunks(&repository, &self.kept).unwrap() == Self::chunks(0));
    }

    /// Checks that a prune that failed after `done` deletions tells which packs are gone. They are
    /// deleted before all other files.
    fn check_report(&self, report: Option<&PruneReport>, done: usize, case: &str) {
        let gone = &self.dead[..done.min(self.dead.len())];
        let file = |pack: &ObjectId| path(self.template.path(), ObjectName::Pack(*pack));
        let bytes = gone.iter().map(|it| fs::metadata(file(it)).unwrap().len());
        let reported = report.map(|it| (&it.deleted[..], it.bytes_freed));
        assert_eq!(reported.unwrap_or_default(), (gone, bytes.sum()), "{case}");
    }

    /// Runs with a lock that `lose` takes away in the middle. Then `done` files must
    /// have been deleted and no more, and a repeated run must do the rest. `root` is where the
    /// repository is used, and `directory` where its files are.
    fn lose_and_repeat(
        &self,
        (deleting, done, case): (Deleting, usize, &str),
        (root, directory): (&Path, &Path),
        lose: impl FnOnce(&Faults),
    ) {
        let (repository, faults) = open_logged(root);
        lose(&faults);

        let failed = self.run(deleting, &repository).unwrap_err();

        assert_eq!(deletions(&faults.log()).count(), done, "{case}");
        let (forgotten, pruned) = match deleting {
            Deleting::Forget => (done, 0),
            Deleting::Prune => (0, done),
        };
        self.check_report(failed.report.as_deref(), pruned, case);
        match &failed.error {
            Error::PartlyForgotten { forgotten, source } => {
                assert_eq!(*forgotten, self.chosen[..done], "{case}");
                assert!(done > 0 && is_lost_lock(source), "{case}: {source:?}");
            }
            error => assert!(forgotten == 0 && is_lost_lock(error), "{case}: {error:?}"),
        }
        // The result and the repository are still there, but must not keep the lock.
        let other = Repository::open(root).unwrap();
        once_free(|| other.backups()).unwrap_or_else(|error| panic!("{case}: {error}"));
        let backups = 1 + self.chosen.len();
        self.check_backups(directory, backups - forgotten, case);
        let repeat = || self.run(deleting, &other).map_err(|it| it.error);
        once_free(repeat).unwrap_or_else(|error| panic!("{case}: {error}"));
        drop(failed);
        let left = pack_ids(directory);
        match deleting {
            Deleting::Forget => self.check_backups(directory, 1, case),
            Deleting::Prune => {
                self.check_backups(directory, backups, case);
                assert!(self.dead.iter().all(|pack| !left.contains(pack)), "{case}");
            }
        }
    }
}

/// Both operations with each of the locks.
fn cases() -> impl Iterator<Item = (Deleting, LockName)> {
    let both = |deleting| LOCKS.map(|lock| (deleting, lock));
    DELETING.into_iter().flat_map(both)
}

/// The lock is lost before each deletion in turn, right before the locks are checked for it.
#[test]
fn both_locks_are_checked_before_every_deletion() {
    let aged = Aged::new();
    for (deleting, lock) in cases() {
        let (log, deletions) = aged.control(deleting);
        // For a prune, the packs, an index file and a tombstone.
        let expected = [3, 12][usize::from(deleting == Deleting::Prune)];
        assert!(deletions.len() >= expected, "{deleting:?}: {log:?}");
        for (done, &position) in deletions.iter().enumerate() {
            let case = format!("{deleting:?}, {lock:?} lost after {done} deletions");
            let checks = position - LOCKS.len();
            assert_eq!(log[checks..position], [Op::Confirm, Op::Confirm], "{case}");
            let dir = aged.copy();
            let lose = lose_after(checks, lock);
            aged.lose_and_repeat((deleting, done, &case), (dir.path(), dir.path()), lose);
        }
    }
}

/// The same with a real server, right after the second deletion.
#[cfg(windows)]
#[test]
fn lost_lock_stops_deletions() {
    const DONE: usize = 2;
    let aged = Aged::new();
    for (deleting, lock) in cases() {
        let case = format!("{deleting:?}, {lock:?}");
        let after = aged.control(deleting).1[DONE - 1] + 1;
        let file = match lock {
            LockName::Writer => r"locks\writer",
            LockName::Readers => r"locks\readers",
        };
        let dir = aged.copy();
        let share = std::sync::Arc::new(share::Share::new(dir.path()));
        let closing = std::sync::Arc::clone(&share);
        let lose = |faults: &Faults| faults.call_after(after, move || closing.close_file(file));
        aged.lose_and_repeat((deleting, DONE, &case), (share.path(), dir.path()), lose);
    }
}

/// Deleting a blocked file is tried for up to 10 s, in which the lock can go too.
#[test]
fn lock_lost_during_a_failed_deletion_is_not_a_file_that_stays() {
    let aged = Aged::new();
    let (log, deletions) = aged.control(Deleting::Prune);
    let last = *deletions.last().unwrap();
    let Op::Remove(stuck @ ObjectName::Tombstone(_)) = log[last] else {
        panic!("{:?}", log[last]);
    };
    for lock in LOCKS {
        let dir = aged.copy();
        let (repository, faults) = open_logged(dir.path());
        faults.fail_removal_of(stuck);
        lose_after(last + 1, lock)(&faults);

        let Interrupted { error, report } = prune_reporting(&repository).unwrap_err();

        assert!(is_lost_lock(&error), "{lock:?}: {error:?}");
        assert!(report.as_ref().unwrap().undeleted.is_empty(), "{lock:?}");
        aged.check_report(report.as_deref(), aged.dead.len(), "failed deletion");
    }
}

/// Runs with a file that cannot be deleted, and loses the writer lock right before the `checks`
/// checks for the next deletion.
fn lose_after_stuck<R: std::fmt::Debug>(
    root: &Path,
    (stuck, checks): (ObjectName, usize),
    run: impl Fn(&Repository) -> Result<R, Interrupted<R>>,
) -> R {
    let run = |lose_at| {
        let dir = copy_repository(root);
        let (repository, faults) = open_logged(dir.path());
        faults.fail_removal_of(stuck);
        lose_after(lose_at, LockName::Writer)(&faults);
        (run(&repository), faults.log())
    };
    let log = run(usize::MAX).1;
    let mut from_stuck = deletions(&log).skip_while(|&at| log[at] != Op::Remove(stuck));
    let next = from_stuck.nth(1).unwrap();
    let Interrupted { error, report } = run(next - checks).0.unwrap_err();
    assert!(is_lost_lock(&error), "{stuck}: {error:?}");
    *report.unwrap()
}

#[test]
fn files_that_stay_are_reported_after_a_lost_lock() {
    let aged = Aged::new();
    let (log, deletions) = aged.control(Deleting::Prune);
    let (_, all_but_last) = deletions.split_last().unwrap();
    for (done, &position) in all_but_last.iter().enumerate() {
        let Op::Remove(stuck) = log[position] else {
            unreachable!()
        };
        let stuck_file = (stuck, LOCKS.len());
        let report = lose_after_stuck(aged.template.path(), stuck_file, prune_reporting);
        let undeleted: Vec<_> = report.undeleted.iter().map(|it| it.file).collect();
        assert_eq!(undeleted, [stuck]);
        assert_eq!(report.deleted, aged.dead[..done.min(aged.dead.len())]);
    }
}

/// `verify --retire-damaged` deletes too, under the writer lock.
#[test]
fn lost_lock_stops_the_deletion_of_damaged_tombstones() {
    let damaged = Damaged::new();
    let second = ObjectName::Tombstone(ObjectId::from_bytes([8; 16]));
    let file = fs::read(path(damaged.root(), TOMBSTONE)).unwrap();
    write_file(damaged.root(), second, &file);
    let control = damaged.copy();
    let (repository, faults) = open_logged(control.root());
    assert_eq!(retire(&repository).unwrap().deleted.len(), 2);
    let log = faults.log();
    let positions: Vec<_> = deletions(&log).collect();
    let order = [TOMBSTONE, second];
    assert_eq!(positions.len(), 2);
    let report = lose_after_stuck(damaged.root(), (TOMBSTONE, 1), retire_reporting);
    let undeleted: Vec<_> = report.undeleted.iter().map(|it| it.file).collect();
    assert_eq!((report.deleted, undeleted), (vec![], vec![TOMBSTONE]));

    for (done, position) in positions.into_iter().enumerate() {
        assert_eq!(log[position - 1], Op::Confirm);
        let copy = damaged.copy();
        let (repository, faults) = open_logged(copy.root());
        lose_after(position - 1, LockName::Writer)(&faults);

        let Interrupted { error, report } = retire_reporting(&repository).unwrap_err();

        assert!(is_lost_lock(&error), "{done}: {error:?}");
        assert_eq!(report.unwrap().deleted, order[..done]);
        let tombstones = names(copy.root(), ObjectKind::Tombstone);
        let left = tombstones.iter().filter(|it| order.contains(it));
        assert_eq!(left.count(), 2 - done);
        // The new tombstone is there already.
        assert_eq!(retire(&copy.open()).unwrap().deleted.len(), 2 - done);
    }
}

/// A writer whose lock `lose` takes away, and a second one that commits before or after the first
/// tries to. Only the second backup may exist.
fn check_closed_session(
    (root, directory): (&Path, &Path),
    is_second_first: bool,
    lose: impl FnOnce(&Faults),
) {
    create(directory, 0);
    let (repository, faults) = open_logged(root);
    let mut first = repository.start_session(&OPTIONS).unwrap();
    let content = store(&mut first, "first", &noise_chunks(0..3)).unwrap();
    lose(&faults);
    let other = Repository::open(root).unwrap();
    let back_up_second = || once_free(|| back_up(&other, "second", &noise_chunks(2..5)));
    let early = is_second_first.then(|| back_up_second().unwrap());

    let result = first.commit(content, &CancelToken::default());

    let error = result.as_ref().unwrap_err();
    assert!(is_lost_lock(error), "{error:?}");
    assert_eq!(backup_ids(&other).len(), usize::from(is_second_first));
    let second = early.unwrap_or_else(|| back_up_second().unwrap());
    assert_eq!(backup_ids(&other), [second]);
    assert!(read_chunks(&other, &second).unwrap() == noise_chunks(2..5));
    assert_eq!(verify(&other).findings.len(), 0);
}

/// On a share, the second writer takes the lock only after the commit of the first failed.
#[test]
fn closed_session_prevents_commit() {
    let dir = tempfile::tempdir().unwrap();
    check_closed_session((dir.path(), dir.path()), true, |faults| {
        faults.release_lock(LockName::Writer);
    });
    #[cfg(windows)]
    {
        let dir = tempfile::tempdir().unwrap();
        let share = share::Share::new(dir.path());
        check_closed_session((share.path(), dir.path()), false, |_| {
            share.close_file(r"locks\writer");
        });
    }
}
