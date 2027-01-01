//! Runs a backup of a disk, and a restore to an image.

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use skugga_engine::Error;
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
use super::seam::{LIMIT, Pause, WatchedSnapshots, Watcher};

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

/// What a backup needs.
pub struct Run<'a> {
    pub devices: &'a Devices,
    pub disk: u32,
    pub snapshots: &'a dyn SnapshotProvider,
    pub repository: &'a Repository,
}

impl Run<'_> {
    /// `exclude` has the numbers of partitions.
    pub fn start(&self, exclude: &[u32]) -> Result<Report, Error> {
        let control = Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        };
        self.start_with(exclude, &control)
    }

    pub fn start_with(&self, exclude: &[u32], control: &Control<'_>) -> Result<Report, Error> {
        let started = Instant::now();
        let backup = DiskBackup {
            disk: &WindowsDisk::open(self.devices, self.disk)?,
            snapshots: self.snapshots,
            repository: self.repository,
            options: &DiskBackupOptions {
                exclude: exclude.to_vec(),
                ..Default::default()
            },
            control,
            notice: &|notice| println!("{notice:?}"),
            clock: &SlowClock(started),
        };
        let result = backup.run(NonZeroUsize::new(4).unwrap());
        println!("{result:?} after {:?}", started.elapsed());
        result
    }
}

/// Those that are not about a writer. One of these can fail on a runner at any time.
pub fn other_warnings(report: &Report) -> Vec<&Warning> {
    let warnings = report.warnings.iter();
    warnings
        .filter(|it| !matches!(it, Warning::WriterFailed { .. }))
        .collect()
}

/// Panics unless the backup succeeds without a warning, except about a writer.
pub fn back_up(
    devices: &Devices,
    disk: u32,
    snapshots: &dyn SnapshotProvider,
    repository: &Repository,
) -> Report {
    let run = Run {
        devices,
        disk,
        snapshots,
        repository,
    };
    let report = run.start(&[]).unwrap();
    assert!(other_warnings(&report).is_empty());
    report
}

/// Real snapshots, which `watcher` sees.
pub fn watched(devices: &Devices, watcher: Arc<dyn Watcher>) -> WatchedSnapshots<VssSnapshots> {
    WatchedSnapshots {
        provider: VssSnapshots::new(devices),
        watcher,
    }
}

/// Backs up a disk with one volume in another thread. `act` runs in this one while the snapshot
/// exists, and the backup waits for it before it reads anything. It gets what took the snapshot.
pub fn back_up_during(
    devices: &Devices,
    disk: u32,
    repository: &Repository,
    act: impl FnOnce(&VssSnapshots),
) -> Result<Report, Error> {
    let (pause, was_created, go_on) = Pause::new();
    let snapshots = watched(devices, Arc::new(pause));
    let provider = snapshots.provider.clone();
    let result = thread::scope(move |scope| {
        let backup = scope.spawn(move || {
            let run = Run {
                devices,
                disk,
                snapshots: &snapshots,
                repository,
            };
            run.start(&[])
        });
        // Otherwise the backup has failed before, and its result says why.
        if was_created.recv_timeout(LIMIT).is_ok() {
            act(&provider);
            go_on.send(()).unwrap();
        }
        backup.join().unwrap()
    });
    println!("{result:?}");
    result
}

pub fn expect_no_backup(repository: &Repository) {
    let list = repository.backups().unwrap();
    assert!(list.valid.is_empty() && list.damaged.is_empty());
}

/// Also returns what the snapshots held. `folder` gets their content.
pub fn back_up_with_references(
    disk: u32,
    repository: &Repository,
    folder: &Path,
) -> (Report, Vec<Reference>) {
    let devices = Devices::default();
    let reader = Arc::new(ReferenceReader::new(&devices, folder));
    let snapshots = watched(&devices, reader.clone());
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
