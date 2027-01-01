//! A restore to a disk of Windows that reads back what it wrote. The disk is an image of the
//! harness, which refuses every computer other than a hosted runner.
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
#[allow(dead_code, reason = "shared with other tests")]
mod synthetic;

use std::cell::Cell;

use common::folder::Folder;
use common::restoring::{Asked, back_up, fill};
use common::run::new_repository;
use common::vhdx::Harness;
use skugga_engine::backup::Control;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_engine::source::MemorySource;
use skugga_repo::cancel::CancelToken;
use skugga_windows::WindowsTarget;

/// Disk-restore AC-17.
#[test]
fn read_back_succeeds_on_a_disk() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("read-back").unwrap();
    vhdx.attach().unwrap();
    let number = vhdx.disk_number().unwrap();
    let folder = Folder::new("read-back");
    let repository = new_repository(folder.path());
    let (image, _) = synthetic::small();
    let backup = back_up(&MemorySource::new(image.bytes), &repository);
    // A new disk reads as zeros, also where a zero was not written.
    fill(&repository, number, 0xFF);

    let last = Cell::new(None);
    let control = Control {
        progress: &|progress: Progress| last.set(Some(progress)),
        cancel: &CancelToken::default(),
    };
    let to = DiskRestore {
        authorise: || WindowsTarget::authorise(number, &repository),
        overwrite: true,
        read_back: true,
        notice: &|notice| println!("{notice:?}"),
    };
    let report = restore_to_disk(&repository, &backup, to, &control).unwrap();

    println!("{report:?}");
    assert!(report.read_back);
    let last = last.get().unwrap();
    assert_eq!((last.phase, last.done), (Phase::ReadBack, last.total));
    let asked = Asked {
        disk: number,
        folder: folder.path(),
    };
    assert!(asked.is_offline());
}
