//! What Windows says about a disk that was restored from a backup of real volumes. The disks are
//! images of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use common::folder::Folder;
use common::round_trip::{GIB, expect_accepted, restore_snapshots};
use common::run::new_repository;
use common::vhdx::Harness;

/// Disk-restore AC-02.
#[test]
fn windows_accepts_the_restored_volume() {
    let harness = Harness::start().unwrap();
    let source = harness.create_sized("original", GIB, 512).unwrap();
    let target = harness.create_sized("restored", GIB, 512).unwrap();
    let folder = Folder::new("restored-windows");
    let repository = new_repository(folder.path());
    let (_, references) = restore_snapshots(&source, &target, &repository, folder.path());

    // Windows would change the identity of the second of two equal disks.
    source.detach().unwrap();
    expect_accepted(&target, folder.path(), &references);
}
