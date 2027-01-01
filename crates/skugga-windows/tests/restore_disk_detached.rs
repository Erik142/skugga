//! A disk of Windows that is gone in the middle of a restore to it. Every disk that is written here
//! is an image of the harness, which refuses every computer other than a hosted runner.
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
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use common::device::Device;
use common::folder::Folder;
use common::reference::RawVolume;
use common::restoring::{back_up, fill, restore_to};
use common::run::new_repository;
use common::vhdx::windows_disks::existing_disks;
use common::vhdx::{Harness, Vhdx};
use disk::state;
use skugga_engine::Error;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::report::RestoreReport;
use skugga_engine::source::MemorySource;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;

/// The size of both disks. Large enough that a restore still writes when the disk is gone.
const GIB: u32 = 1;
const LIMIT: Duration = Duration::from_secs(60);
/// On all of the disk that must not be written.
const OTHER: u8 = 0xFF;

/// How a restore ended, and how long after the start of the detaching.
type Ended = (Result<RestoreReport, Error>, Duration);

/// Detaches the disk from another thread, while the restore writes to it. So that it cannot end
/// before, it pauses in the middle until the disk is gone.
fn detach_during_writes(target: &Vhdx, repository: &Repository, backup: &ObjectId) -> Ended {
    let number = target.disk_number().unwrap();
    let (writes, written) = mpsc::channel();
    let (attached, until_detached) = mpsc::channel::<()>();
    let on_progress = move |progress: Progress| {
        if progress.phase != Phase::Write || progress.done == 0 {
            return;
        }
        let _ = writes.send(progress);
        if progress.done > progress.total / 2 {
            // Nothing is sent. This returns when the sender is dropped.
            let _ = until_detached.recv_timeout(LIMIT);
        }
    };
    thread::scope(|scope| {
        let restore = scope.spawn(move || restore_to(repository, backup, number, &on_progress));
        let first = written.recv_timeout(LIMIT).unwrap();
        let started = Instant::now();
        target.detach().unwrap();
        drop(attached);
        println!("detached between {first:?} and {:?}", written.iter().last());
        (restore.join().unwrap(), started.elapsed())
    })
}

/// Detaches the disk between two writes, and attaches `next`, which can get its number.
fn replace_between_writes(
    (target, next): (&Vhdx, &Vhdx),
    repository: &Repository,
    backup: &ObjectId,
) -> Ended {
    let number = target.disk_number().unwrap();
    let started = Cell::new(None);
    let on_progress = |progress: Progress| {
        if progress.phase == Phase::Write && progress.done > 0 && started.get().is_none() {
            started.set(Some(Instant::now()));
            target.detach().unwrap();
            next.attach().unwrap();
            let next = next.disk_number().unwrap();
            println!("disk {number} was detached at {progress:?}, the next one is disk {next}");
        }
    };
    let result = restore_to(repository, backup, number, &on_progress);
    let started = started.get().expect("it was never detached");
    (result, started.elapsed())
}

fn expect_incomplete((result, time): Ended) {
    println!("the restore ended {time:?} after the detaching began");
    let Err(Error::IncompleteTarget { source }) = result else {
        panic!("{result:?}");
    };
    assert!(matches!(*source, Error::Target { .. }), "{source:?}");
    assert!(time < LIMIT, "{time:?}");
}

/// Reads the whole disk.
fn expect_only_other(vhdx: &Vhdx, case: &str) {
    const PIECE: usize = 1 << 20;
    let disk = Device::disk(vhdx.disk_number().unwrap());
    for offset in (0..disk.size()).step_by(PIECE) {
        let piece = disk.read(offset, PIECE);
        let changed = piece.iter().position(|byte| *byte != OTHER);
        assert_eq!(changed, None, "{case}: in the piece at {offset}");
    }
}

/// Disk-restore AC-13.
#[test]
fn detached_target_is_reported() {
    let harness = Harness::start().unwrap();
    let target = harness.create_sized("detached", GIB, 512).unwrap();
    let other = harness.create_sized("other", GIB, 512).unwrap();
    // Those that the runner had before.
    let disks = existing_disks().unwrap();
    assert!(!disks.is_empty());
    let before: Vec<_> = disks.iter().map(|&disk| state(disk)).collect();
    let folder = Folder::new("detached");
    let repository = new_repository(folder.path());
    let image = MemorySource::new(synthetic::large(GIB).bytes);
    let backup = back_up(&image, &repository);
    drop(image);
    target.attach().unwrap();
    other.attach().unwrap();
    fill(&repository, other.disk_number().unwrap(), OTHER);

    expect_incomplete(detach_during_writes(&target, &repository, &backup));
    expect_only_other(&other, "detached during writes");

    other.detach().unwrap();
    target.attach().unwrap();
    expect_incomplete(replace_between_writes(
        (&target, &other),
        &repository,
        &backup,
    ));
    expect_only_other(&other, "replaced between writes");

    for (disk, before) in disks.into_iter().zip(before) {
        assert!(state(disk) == before, "disk {disk} has changed");
    }
}
