//! Runs a backup of a disk, and a restore to an image.

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use skugga_engine::backup::Control;
use skugga_engine::disk::{Clock, DiskBackup, DiskBackupOptions, SnapshotProvider};
use skugga_engine::progress::Progress;
use skugga_engine::report::{Report, Warning};
use skugga_engine::restore::restore;
use skugga_engine::target_file::{Existing, TargetFile};
use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::{CreateOptions, Repository};
use skugga_windows::{Devices, VssSnapshots, WindowsDisk};

use super::reader::{Reference, ReferenceReader};
use super::seam::WatchedSnapshots;

/// How much longer than in a real backup a step of a snapshot may take, because the reference
/// reader reads everything within one.
const PATIENCE: u32 = 5;

/// Runs slower than the real time.
struct SlowClock(Instant);

impl Clock for SlowClock {
    fn now(&self) -> Instant {
        self.0 + self.0.elapsed() / PATIENCE
    }

    fn sleep(&self, duration: Duration) {
        thread::sleep(duration);
    }
}

/// Makes a repository in a new folder below `folder`.
pub fn new_repository(folder: &Path) -> Repository {
    Repository::create(&folder.join("repository"), &CreateOptions::default()).unwrap()
}

/// Panics unless the backup succeeds without a warning, except about a writer: one of them can fail
/// on a runner at any time.
pub fn back_up(
    devices: &Devices,
    disk: u32,
    snapshots: &dyn SnapshotProvider,
    repository: &Repository,
) -> Report {
    let started = Instant::now();
    let backup = DiskBackup {
        disk: &WindowsDisk::open(devices, disk).unwrap(),
        snapshots,
        repository,
        options: &DiskBackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
        notice: &|notice| println!("{notice:?}"),
        clock: &SlowClock(started),
    };
    let report = backup.run(NonZeroUsize::new(4).unwrap()).unwrap();
    println!("{report:?} after {:?}", started.elapsed());
    let is_expected = |it: &Warning| matches!(it, Warning::WriterFailed { .. });
    assert!(report.warnings.iter().all(is_expected));
    report
}

/// Also returns what the snapshots held. `folder` gets their content.
pub fn back_up_with_references(
    disk: u32,
    repository: &Repository,
    folder: &Path,
) -> (Report, Vec<Reference>) {
    let devices = Devices::default();
    let reader = Arc::new(ReferenceReader::new(&devices, folder));
    let snapshots = WatchedSnapshots {
        provider: VssSnapshots::new(&devices),
        watcher: reader.clone(),
    };
    let report = back_up(&devices, disk, &snapshots, repository);
    (report, reader.take_references())
}

/// Writes the disk of a backup to the new file `image`.
pub fn restore_to_image(repository: &Repository, backup: &ObjectId, image: &Path) {
    let directory = repository.directory().unwrap();
    let mut target = TargetFile::open(image, directory, Existing::Refuse).unwrap();
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    let report = restore(repository, backup, &mut target, &control).unwrap();
    println!("{report:?}");
}
