//! What a restore that fails or is cancelled leaves on a disk of Windows. Every disk here is an
//! image of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;
#[path = "../../skugga-guard/tests/common/disk.rs"]
#[allow(dead_code, reason = "shared with the tests of the guard")]
mod disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-engine/tests/support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "../../skugga-engine/tests/support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "../../skugga-engine/tests/support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "../../skugga-engine/tests/support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "../../skugga-engine/tests/support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "common/synthetic.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod synthetic;

use std::cell::Cell;
use std::fs;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use common::damaging::{damages, first_records};
use common::fault_storage::FaultStorage;
use common::folder::Folder;
use common::restoring::{Asked, back_up, restore_to};
use common::run::new_repository;
use common::used_disk::UsedDisk;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::names::VolumeName;
use common::vhdx::windows_disks::disks_with;
use common::vhdx::{Harness, Vhdx};
use disk::state;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::report::RestoreReport;
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_engine::source::MemorySource;
use skugga_engine::target_disk::{DiskError, TargetDescription, TargetDisk};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::StorageOp;
use skugga_repo::storage::LockName;
use skugga_windows::WindowsTarget;

/// `DISK_ATTRIBUTE_OFFLINE`.
const OFFLINE: u64 = 1;
/// Windows may need a moment to find the volumes of a disk.
const LIMIT: Duration = Duration::from_secs(60);
/// How long a disk is watched that must stay offline. Windows finds a volume in less.
const WATCHED: Duration = Duration::from_secs(4);

/// Disk-restore AC-06.
#[test]
fn damaged_backup_leaves_the_disk_untouched() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("damaged").unwrap();
    let used = UsedDisk::new(&vhdx);
    let folder = Folder::new("damaged");
    let repository = new_repository(folder.path());
    let backup = back_up(&MemorySource::new(synthetic::small().0.bytes), &repository);
    let restore = || restore_to(&repository, &backup, used.number, &|_: Progress| {});

    for damage in damages(&repository, &backup) {
        let (case, file) = (damage.case, damage.file);
        let path = repository.directory().unwrap().join(file.to_string());
        let intact = fs::read(&path).unwrap();
        match damage.content {
            Some(content) => fs::write(&path, content).unwrap(),
            None => fs::remove_file(&path).unwrap(),
        }

        let error = restore().unwrap_err();

        assert!((damage.is_expected)(&error, file), "{case}: {error:?}");
        used.expect_untouched(folder.path(), case);
        fs::write(&path, intact).unwrap();
    }
    // Only the damage was in the way.
    restore().unwrap();
}

/// The volumes that Windows has on a disk.
fn volumes_on(disk: u32) -> Vec<VolumeName> {
    let names = skugga_os::volume_names().unwrap();
    let volumes = names.iter().map(|name| VolumeName::parse(name).unwrap());
    // Windows does not name the disks of every volume, such as an empty drive for CDs.
    volumes
        .filter(|volume| disks_with(volume).is_ok_and(|disks| disks.contains(&disk)))
        .collect()
}

/// A disk that was restored before, so that Windows finds a volume on it once it is online.
struct RestoredDisk<'a> {
    vhdx: &'a Vhdx<'a>,
    number: u32,
    repository: &'a Repository,
    backup: ObjectId,
    folder: &'a Path,
}

impl RestoredDisk<'_> {
    /// Restores to the disk while it is online and has a volume, and expects that it is offline
    /// afterwards, and stays so. `on_progress` can cancel the restore.
    fn restore_online(
        &self,
        case: &str,
        on_progress: impl Fn(Progress, &CancelToken),
    ) -> Result<RestoreReport, Error> {
        self.bring_online(case);
        let cancel = CancelToken::default();
        let control = Control {
            progress: &|progress: Progress| on_progress(progress, &cancel),
            cancel: &cancel,
        };
        let to = DiskRestore {
            authorise: || WindowsTarget::authorise(self.number, self.repository),
            overwrite: true,
            read_back: false,
            notice: &|notice| assert!(notice.disk.was_online, "{case}"),
        };
        let result = restore_to_disk(self.repository, &self.backup, to, &control);
        println!("{case}: {result:?}");
        self.expect_stays_offline(case);
        result
    }

    /// With the volume of the backup.
    fn bring_online(&self, case: &str) {
        restore_to(
            self.repository,
            &self.backup,
            self.number,
            &|_: Progress| {},
        )
        .unwrap();
        let disk = Disk::of(self.vhdx).unwrap();
        disk.change(Kind::Online).unwrap();
        let online = Instant::now();
        while volumes_on(self.number).is_empty() {
            assert!(online.elapsed() < LIMIT, "{case}: no volume");
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn expect_stays_offline(&self, case: &str) {
        let returned = Instant::now();
        while returned.elapsed() < WATCHED {
            assert_eq!(state(self.number).0 & OFFLINE, OFFLINE, "{case}");
            assert_eq!(volumes_on(self.number), [], "{case}");
            thread::sleep(Duration::from_millis(200));
        }
        let asked = Asked {
            disk: self.number,
            folder: self.folder,
        };
        assert!(asked.is_offline(), "{case}");
    }
}

/// Disk-restore AC-12.
#[test]
fn target_stays_offline_after_the_first_write() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("offline").unwrap();
    vhdx.attach().unwrap();
    let folder = Folder::new("offline");
    let repository = new_repository(folder.path());
    let backup = back_up(&MemorySource::new(synthetic::small().0.bytes), &repository);
    let disk = RestoredDisk {
        vhdx: &vhdx,
        number: vhdx.disk_number().unwrap(),
        repository: &repository,
        backup,
        folder: folder.path(),
    };

    disk.restore_online("success", |_, _| {}).unwrap();

    // The phase starts after the first write.
    let result = disk.restore_online("cancel", |progress, cancel| {
        if progress.phase == Phase::Write {
            cancel.cancel();
        }
    });
    let cause = cause_of_incomplete(result);
    assert!(matches!(cause, Error::Cancelled), "{cause:?}");

    let [_, chunk] = first_records(&repository, &backup);
    let root = repository.directory().unwrap();
    let damaged = chunk.damaged(root);
    // The disk needs the intact pack before. No check in advance reads the content of a chunk.
    let result = disk.restore_online("damaged chunk", |progress, _| {
        if progress.phase == Phase::Check {
            fs::write(root.join(chunk.pack.to_string()), &damaged).unwrap();
        }
    });
    let cause = cause_of_incomplete(result);
    assert!(
        matches!(&cause, Error::Corrupt { object, .. } if *object == chunk.pack),
        "{cause:?}"
    );
}

fn cause_of_incomplete(result: Result<RestoreReport, Error>) -> Error {
    match result {
        Err(Error::IncompleteTarget { source }) => *source,
        other => panic!("{other:?}"),
    }
}

/// A disk with which something happens right after it was taken offline. It must not be written.
struct Interrupted<'a> {
    disk: WindowsTarget,
    after_offline: &'a dyn Fn(),
}

impl TargetDisk for Interrupted<'_> {
    fn describe(&self) -> TargetDescription {
        self.disk.describe()
    }

    fn take_offline(&mut self) -> Result<(), DiskError> {
        self.disk.take_offline()?;
        (self.after_offline)();
        Ok(())
    }

    fn bring_online(&mut self) -> Result<(), DiskError> {
        self.disk.bring_online()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.disk.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, _: &[u8]) -> Result<(), DiskError> {
        panic!("a write at {offset}");
    }

    fn flush(&mut self) -> io::Result<()> {
        self.disk.flush()
    }
}

/// Restores to a used disk from `repository`, and calls `interrupt` once the disk is offline.
/// `known` is the same repository, for the guard, which has to know where it is.
fn restore_interrupted(
    used: &UsedDisk,
    (known, repository, backup): (&Repository, &Repository, &ObjectId),
    cancel: &CancelToken,
    interrupt: &dyn Fn(),
) -> Error {
    let was_offline = Cell::new(false);
    let after_offline = || {
        was_offline.set(state(used.number).0 & OFFLINE != 0);
        println!("offline, {}", used.changes());
        interrupt();
    };
    let to = DiskRestore {
        authorise: || {
            let disk = WindowsTarget::authorise(used.number, known)?;
            Ok(Interrupted {
                disk,
                after_offline: &after_offline,
            })
        },
        overwrite: true,
        read_back: false,
        notice: &|notice| assert!(notice.disk.was_online),
    };
    let control = Control {
        progress: &|_: Progress| {},
        cancel,
    };
    let error = restore_to_disk(repository, backup, to, &control).unwrap_err();
    assert!(was_offline.get(), "{error:?}");
    error
}

/// Disk-restore AC-19.
#[test]
fn failure_before_the_first_write_changes_nothing() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("unwritten").unwrap();
    let used = UsedDisk::new(&vhdx);
    let folder = Folder::new("unwritten");
    let repository = new_repository(folder.path());
    let backup = back_up(&MemorySource::new(synthetic::small().0.bytes), &repository);

    let cancel = CancelToken::default();
    let same = (&repository, &repository, &backup);
    let error = restore_interrupted(&used, same, &cancel, &|| cancel.cancel());
    assert!(matches!(error, Error::Cancelled), "{error:?}");
    used.expect_untouched(folder.path(), "cancel");

    let storage = FaultStorage::new(repository.directory().unwrap());
    let faults = storage.faults();
    let faulty = Repository::open_in(Box::new(storage)).unwrap();
    let lose_lock = || faults.lose_lock(LockName::Readers);
    let from = (&repository, &faulty, &backup);
    let error = restore_interrupted(&used, from, &CancelToken::default(), &lose_lock);
    let op = StorageOp::ConfirmLock;
    assert!(
        matches!(&error, Error::Storage { op: failed, .. } if *failed == op),
        "{error:?}"
    );
    used.expect_untouched(folder.path(), "lost readers lock");
}
