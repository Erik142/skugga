//! Windows finds no old file system where the backup has a partition without content. Every disk
//! here is an image of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;
#[path = "../../skugga-engine/tests/support/excluding_disk.rs"]
mod excluding_disk;
#[path = "../../skugga-engine/tests/support/fake_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "../../skugga-engine/tests/support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "../../skugga-engine/tests/support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "../../skugga-engine/tests/support/ntfs_volume.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_volume;

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use common::folder::Folder;
use common::restoring::restore_to;
use common::run::new_repository;
use common::vhdx::Harness;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::queries::{Query, partitions_of};
use common::vhdx::volumes::{FileSystem, NewVolume};
use excluding_disk::Excluding;
use skugga_engine::disk::BitLocker;
use skugga_engine::progress::Progress;

const MIB: u64 = 1 << 20;
/// Where the old volume is, and the excluded partition of the backup.
const OLD_MIB: u32 = 300;
const OLD_LEN_MIB: u32 = 64;
/// Windows may need a moment to find the volumes of a disk.
const LIMIT: Duration = Duration::from_secs(15);

/// Waits until Windows has a volume for the partition at `offset`, and returns the file system that
/// it finds in it.
fn file_system_at(disk: u32, offset: u64, folder: &Path) -> Option<String> {
    let log = folder.join("partitions.log");
    let started = Instant::now();
    loop {
        let list = Query::Partitions.run(&log, |name| std::env::var(name).ok());
        let found = partitions_of(&list.unwrap(), disk).unwrap();
        println!("after {:?}: {found:?}", started.elapsed());
        let mut with_volume = found.into_iter().filter(|it| it.volume.is_some());
        if let Some(partition) = with_volume.find(|it| it.offset == offset) {
            return partition.file_system;
        }
        assert!(started.elapsed() < LIMIT, "no volume at {offset}");
        thread::sleep(Duration::from_millis(500));
    }
}

/// Disk-restore AC-21.
#[test]
fn old_file_system_is_not_found_in_unstored_partition() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("unstored", 1, 512).unwrap();
    vhdx.attach().unwrap();
    let old = NewVolume {
        start_mib: Some(OLD_MIB),
        mib: Some(OLD_LEN_MIB),
        file_system: FileSystem::Ntfs { cluster_size: 4096 },
    };
    let disk = Disk::of(&vhdx).unwrap();
    disk.change(Kind::AddVolume(old)).unwrap();
    let number = vhdx.disk_number().unwrap();
    let folder = Folder::new("unstored");
    let place = u64::from(OLD_MIB) * MIB..u64::from(OLD_MIB + OLD_LEN_MIB) * MIB;
    // So that the answer after the restore means something.
    let before = file_system_at(number, place.start, folder.path());
    assert_eq!(before.as_deref(), Some("NTFS"));
    let repository = new_repository(folder.path());
    let source = Excluding {
        sector_size: 512,
        len: 1024 * MIB,
        excluded: std::slice::from_ref(&place),
        volume_at: 500 * MIB,
        bitlocker: BitLocker::Off,
    };
    let backup = source.back_up(&repository);

    let report = restore_to(&repository, &backup, number, &|_: Progress| {}).unwrap();

    assert_eq!(report.unstored.len(), 1);
    // The volumes of before are gone, so the disk is asked anew.
    Disk::of(&vhdx).unwrap().change(Kind::Online).unwrap();
    let found = file_system_at(number, place.start, folder.path());
    assert!(matches!(found.as_deref(), None | Some("RAW")), "{found:?}");
}
