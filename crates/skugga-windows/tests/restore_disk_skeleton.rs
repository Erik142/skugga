//! The first restores to a disk of Windows, and how fast they are. Every disk here is an image of
//! the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;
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
mod synthetic;

use std::cell::Cell;
use std::time::Instant;

use common::device::Device;
use common::folder::Folder;
use common::reference::RawVolume;
use common::restoring::{Asked, back_up, fill, restore_to};
use common::run::new_repository;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::{Harness, Vhdx};
use restored_image::assert_same_image;
use skugga_engine::Error;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::source::{BlockSource, MemorySource};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;

/// The size of the disk that shows the speed.
const GIB: u32 = 2;

/// Disk-restore FR-01, FR-05, FR-08 and FR-09.
#[test]
fn restore_writes_a_virtual_disk() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("restored").unwrap();
    vhdx.attach().unwrap();
    let number = vhdx.disk_number().unwrap();
    let folder = Folder::new("restored");
    let repository = new_repository(folder.path());
    let (image, expected) = synthetic::small();
    let partitions = image.partitions;
    let backup = back_up(&MemorySource::new(image.bytes), &repository);

    restore_to(&repository, &backup, number, &|_: Progress| {}).unwrap();

    // Before Windows can write to it. A new disk is zero where nothing was restored.
    let found = Device::disk(number).read(0, expected.len());
    assert_same_image(&found, &expected, "before it is online");
    let asked = Asked {
        disk: number,
        folder: folder.path(),
    };
    assert!(asked.is_offline());

    Disk::of(&vhdx).unwrap().change(Kind::Online).unwrap();
    assert!(!asked.is_offline());
    assert_eq!(asked.partitions(partitions.len()), partitions);
}

/// Prints what the limits of the other tests are planned with, and what Windows answers to a write
/// to a disk that is gone.
#[test]
fn speed_of_a_restore_and_a_detached_disk_are_shown() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("speed", GIB, 512).unwrap();
    vhdx.attach().unwrap();
    let number = vhdx.disk_number().unwrap();
    let folder = Folder::new("speed");
    let repository = new_repository(folder.path());
    let image = MemorySource::new(synthetic::large(GIB).bytes);
    let backup = timed("backup", || back_up(&image, &repository));

    timed("filling the disk", || fill(&repository, number, 0xFF));
    timed("restore", || {
        restore_to(&repository, &backup, number, &|_: Progress| {}).unwrap();
    });
    timed("reading the disk and comparing", || {
        expect_partition(number, &image);
    });

    detach_during_restore(&vhdx, &repository, &backup);
}

/// Of [`synthetic::large`].
fn expect_partition(disk: u32, image: &MemorySource) {
    const PIECE: usize = 1 << 20;
    let disk = Device::disk(disk);
    let size = disk.size();
    assert_eq!(size, image.size());
    let mut expected = vec![0; PIECE];
    for offset in (0..size).step_by(PIECE) {
        image.read_at(offset, &mut expected).unwrap();
        let found = disk.read(offset, PIECE);
        assert!(found == expected, "the piece at {offset} differs");
    }
}

/// The image is detached from the thread of the restore, so no write is in progress meanwhile.
fn detach_during_restore(vhdx: &Vhdx, repository: &Repository, backup: &ObjectId) {
    let number = vhdx.disk_number().unwrap();
    let detached = Cell::new(None);
    let detach = |progress: Progress| {
        if progress.phase == Phase::Write && progress.done > 0 && detached.get().is_none() {
            vhdx.detach().unwrap();
            detached.set(Some(Instant::now()));
            println!("detached at {progress:?}");
        }
    };

    let result = restore_to(repository, backup, number, &detach);

    let time = detached.get().expect("it was never detached").elapsed();
    println!("the restore ended {time:?} after the disk was gone");
    let Err(Error::IncompleteTarget { source }) = result else {
        panic!("{result:?}");
    };
    assert!(matches!(*source, Error::Target { .. }), "{source:?}");
}

/// Prints how long it takes, and the speed for [`GIB`].
fn timed<T>(what: &str, act: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let result = act();
    let time = started.elapsed();
    let speed = f64::from(GIB << 10) / time.as_secs_f64();
    println!("{what}: {time:?}, {speed:.0} MiB/s");
    result
}
