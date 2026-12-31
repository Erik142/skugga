//! A repository on a volume that becomes full (windows-storage FR-13). It is the volume of a disk
//! image, so this runs only on a hosted runner.
#![cfg(windows)]

mod common;
#[path = "common/disks.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod disks;
#[path = "common/ledger.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ledger;
#[path = "common/programs.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod programs;
#[path = "common/vhdx.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod vhdx;

use skugga_repo::{Error, Repository};

use common::fixture::{back_up, backup_ids, create, noise_chunks, read_chunks};
use disks::{Disk, Kind};
use vhdx::Harness;

/// Windows-storage AC-17.
#[test]
fn full_volume_is_reported() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("full").unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    disk.change(Kind::Format).unwrap();
    let root = disk.root().unwrap().join("repository");
    let repository = create(&root, 0);
    let earlier = back_up(&repository, "earlier", &noise_chunks(0..16)).unwrap();

    // 64 MiB, which is as much as the whole disk has.
    let result = back_up(&repository, "larger", &noise_chunks(16..1040));

    assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
    let reopened = Repository::open(&root).unwrap();
    assert_eq!(backup_ids(&reopened), [earlier]);
    assert!(read_chunks(&reopened, &earlier).unwrap() == noise_chunks(0..16));
}
