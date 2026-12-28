//! A restore whose readers lock is lost (windows-storage FR-23, FR-24, BR-03).
//!
//! On a share of the same computer, the lock of a closed file stays until its holder drops the
//! handle. That a prune then deletes something is therefore only shown with fakes.

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-repo/tests/common/mod.rs"]
mod common;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/hooked.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod hooked;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[cfg(windows)]
#[path = "../../skugga-repo/tests/common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use common::fault_storage::{Faults, Op};
use common::fixture::create;
use common::pruned::{age_tombstones, prune};
use common::verified::open_logged;
use hooked::HookedTarget;
use images::{Image, noise};
use restored_image::assert_same_image;
use skugga_engine::Error;
use skugga_engine::report::RestoreReport;
use skugga_engine::target_file::{Existing, TargetFile};
use skugga_repo::Repository;
use skugga_repo::error::StorageOp;
use skugga_repo::storage::{LocalStorage, LockMode, LockName, Storage};
use stored_backup::restore_run::restore_quietly;
use stored_backup::{CHUNK, StoredBackup};
use tempfile::TempDir;

/// How long the lock of a dropped handle may stay on a share.
const FREE_LIMIT: Duration = Duration::from_secs(5);
const OLD: &[u8] = b"an older image";

/// An existing target and the path of an absent one.
struct Targets {
    directory: TempDir,
    old: PathBuf,
}

impl Targets {
    fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let old = directory.path().join("old.img");
        fs::write(&old, OLD).unwrap();
        Self { directory, old }
    }

    fn absent(&self) -> PathBuf {
        self.directory.path().join("absent.img")
    }
}

/// Restores from the repository at `root`. `prepare` gets the faults before that, and `before` is
/// called with the number of earlier operations before each operation on the target.
fn restore_from(
    (stored, root): (&StoredBackup, &Path),
    path: &Path,
    prepare: impl FnOnce(&Faults),
    mut before: impl FnMut(&Faults, usize),
) -> Result<RestoreReport, Error> {
    let (repository, faults) = open_logged(root);
    prepare(&faults);
    let target = TargetFile::open(path, root, Existing::Overwrite).unwrap();
    let mut target = HookedTarget::new(target, |operations| before(&faults, operations));
    restore_quietly(&repository, &stored.id, &mut target)
}

/// The numbers of operations after which the restore has the lock and its target is unchanged.
fn moments_of_checks(stored: &StoredBackup) -> std::ops::Range<usize> {
    let targets = Targets::new();
    let mut log = Vec::new();
    let keep_log = |faults: &Faults, operations| {
        if operations == 0 {
            log = faults.log();
        }
    };
    let root = stored.root.path();
    restore_from((stored, root), &targets.old, |_| {}, keep_log).unwrap();
    let taken = Op::Lock(LockName::Readers, LockMode::Shared);
    let locked = log.iter().position(|op| *op == taken).unwrap();
    // The last thing before the target is changed.
    assert_eq!(log.last(), Some(&Op::Confirm), "{log:?}");
    locked + 1..log.len()
}

/// Whether nobody holds the readers lock, at the latest after the time that a share may take.
fn is_free(root: &Path) -> bool {
    let storage = LocalStorage::new(root);
    let take = || storage.lock(LockName::Readers, LockMode::Exclusive);
    let start = Instant::now();
    loop {
        if take().unwrap().is_some() {
            return true;
        }
        if !cfg!(windows) || start.elapsed() > FREE_LIMIT {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Fails unless a restore whose lock `lose` takes away changes nothing.
fn expect_stopped((stored, root): (&StoredBackup, &Path), case: &str, lose: impl Fn(&Faults)) {
    let targets = Targets::new();
    for path in [&targets.old, &targets.absent()] {
        let result = restore_from((stored, root), path, &lose, |_, _| {});

        let op = StorageOp::ConfirmLock;
        assert!(
            matches!(&result, Err(Error::Storage { op: failed, .. }) if *failed == op),
            "{case}: {result:?}"
        );
        assert_eq!(fs::read(&targets.old).unwrap(), OLD, "{case}");
        assert!(!targets.absent().exists(), "{case}");
        assert!(is_free(root), "{case}: the lost lock is still held");
    }
}

#[test]
fn lost_readers_lock_stops_a_restore_in_time() {
    let stored = StoredBackup::new();
    let moments = moments_of_checks(&stored);
    for moment in moments.clone() {
        let case = format!("lost after {moment} of {moments:?}");
        expect_stopped((&stored, stored.root.path()), &case, |faults| {
            let other = faults.clone();
            faults.call_after(moment, move || other.lose_lock(LockName::Readers));
        });
    }
    #[cfg(windows)]
    for moment in [moments.start, moments.end - 1] {
        let share = std::sync::Arc::new(share::Share::new(stored.root.path()));
        let case = format!("share, closed after {moment} of {moments:?}");
        expect_stopped((&stored, share.path()), &case, |faults| {
            let closing = std::sync::Arc::clone(&share);
            faults.call_after(moment, move || closing.close_file(r"locks\readers"));
        });
    }
}

/// A backup in a repository that also has old packs which nothing needs.
fn beside_dead_packs() -> StoredBackup {
    let root = TempDir::new().unwrap();
    // One blob in each pack.
    let repository = create(root.path(), 0);
    let first = StoredBackup::first_in((root, repository), Image::new(&[noise(1, 3 * CHUNK)]));
    let changed = [noise(1, CHUNK), noise(2, 3 * CHUNK)].concat();
    let second = StoredBackup::first_in((first.root, first.repository), Image::new(&[changed]));
    second.repository.forget(&[first.id]).unwrap();
    assert!(!prune(&second.repository).unwrap().retired.is_empty());
    age_tombstones(second.root.path());
    second
}

/// Restores over an older image. After the first change, `lose` takes the lock away and somebody
/// prunes. Returns how many packs that deleted.
fn restore_beside_prune(
    (stored, root): (&StoredBackup, &Path),
    lose: impl Fn(&Faults),
) -> Option<usize> {
    let targets = Targets::new();
    let mut deleted = None;
    let before = |faults: &Faults, operations| {
        if operations == 1 {
            assert_ne!(fs::metadata(&targets.old).unwrap().len(), OLD.len() as u64);
            lose(faults);
            let other = Repository::open(root).unwrap();
            deleted = Some(prune(&other).unwrap().deleted.len());
        }
    };

    restore_from((stored, root), &targets.old, |_| {}, before).unwrap();

    let restored = fs::read(&targets.old).unwrap();
    assert_same_image(&restored, &stored.image, "restored");
    deleted
}

#[test]
fn restore_goes_on_after_a_lost_lock() {
    let stored = beside_dead_packs();
    let root = stored.root.path();
    // The control: while the lock is held, nothing is deleted.
    assert_eq!(restore_beside_prune((&stored, root), |_| {}), Some(0));
    #[cfg(windows)]
    {
        let stored = beside_dead_packs();
        let share = share::Share::new(stored.root.path());
        let close = |_: &Faults| share.close_file(r"locks\readers");
        assert!(restore_beside_prune((&stored, share.path()), close).is_some());
    }

    let release = |faults: &Faults| faults.release_lock(LockName::Readers);
    let deleted = restore_beside_prune((&stored, root), release);

    assert!(deleted.is_some_and(|packs| packs > 0), "{deleted:?}");
}
