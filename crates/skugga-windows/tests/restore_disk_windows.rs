//! What Windows says about a disk that was restored from a backup of real volumes. The disks are
//! images of the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use common::files::read_files;
use common::folder::Folder;
use common::restoring::Asked;
use common::round_trip::{GIB, restore_snapshots};
use common::run::new_repository;
use common::vhdx::Harness;
use common::vhdx::disks::{Disk, Kind};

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
    let disk = Disk::of(&target).unwrap();
    disk.change(Kind::Online).unwrap();
    let asked = Asked {
        disk: target.disk_number().unwrap(),
        folder: folder.path(),
    };
    let volumes = asked.ntfs_volumes(references.len());
    assert_eq!(volumes.len(), references.len());

    // Every volume is checked before the first assertion, so that one run shows all results.
    let results: Vec<_> = volumes
        .iter()
        .map(|volume| {
            let files = read_files(&volume.root());
            let checked = disk.change(Kind::CheckVolume(volume));
            println!("{volume:?}: {} files, check: {checked:?}", files.len());
            (files, checked)
        })
        .collect();
    for ((files, checked), reference) in results.into_iter().zip(&references) {
        assert_eq!(files, reference.files);
        checked.unwrap();
    }
}
