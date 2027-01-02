//! A target that Windows does not write to is refused before anything is done with it (disk-restore
//! FR-23). Every disk here is an image of the harness, which refuses every computer other than a
//! hosted runner.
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

use common::folder::Folder;
use common::restoring::{back_up, restore_to};
use common::run::new_repository;
use common::used_disk::UsedDisk;
use common::vhdx::Harness;
use common::vhdx::disks::{Disk, Kind};
use disk::state;
use skugga_engine::Error;
use skugga_engine::progress::Progress;
use skugga_engine::source::MemorySource;

/// `DISK_ATTRIBUTE_READ_ONLY`.
const READ_ONLY: u64 = 2;

/// Disk-restore AC-24.
#[test]
fn write_protected_disk_is_refused_unchanged() {
    let harness = Harness::start().unwrap();
    let folder = Folder::new("write-protected");
    let repository = new_repository(folder.path());
    let backup = back_up(&MemorySource::new(synthetic::small().0.bytes), &repository);
    let images = ["set", "attached"].map(|name| harness.create(name).unwrap());
    let set = UsedDisk::new(&images[0]);
    let mut attached = UsedDisk::new(&images[1]);
    let disk = Disk::of(&images[0]).unwrap();
    disk.change(Kind::ReadOnly).unwrap();
    assert_eq!(state(set.number).0 & READ_ONLY, READ_ONLY);
    images[1].detach().unwrap();
    images[1].attach_read_only().unwrap();
    attached.number = images[1].disk_number().unwrap();

    let cases = [("set read-only", &set), ("attached read-only", &attached)];
    // Both before the first check, so that a failure shows what happened to each.
    let outcomes = cases.map(|(case, used)| {
        let before = state(used.number);
        println!("{case}: disk {}, attributes {:#x}", used.number, before.0);
        let result = restore_to(&repository, &backup, used.number, &|_: Progress| {});
        (before, result)
    });

    for ((case, used), (before, result)) in cases.into_iter().zip(outcomes) {
        assert!(
            matches!(&result, Err(Error::GuardRefused { reason, .. }) if reason.contains("write-protected")),
            "{case}: {result:?}"
        );
        // The attributes say whether it is online.
        assert!(state(used.number) == before, "{case}");
        used.expect_untouched(folder.path(), case);
    }
}
