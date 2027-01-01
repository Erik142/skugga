//! A backup of a disk refuses a repository on a volume that it is to store, whatever way leads
//! there. The disks are images of the harness, which refuses every computer other than a hosted
//! runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;
#[path = "../../skugga-repo/tests/common/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod links;
#[path = "../../skugga-repo/tests/common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;

use std::path::{Path, PathBuf};

use common::folder::Folder;
use common::run::{Run, new_repository};
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::volumes::{FileSystem, NewVolume};
use common::vhdx::{Harness, Vhdx};
use links::junction;
use share::Share;
use skugga_engine::Error;
use skugga_engine::disk::{SnapshotProvider, SnapshotSession};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_windows::Devices;

/// Every backup asks it for its first snapshot, also for one that fails later.
struct NoSnapshots;

impl SnapshotProvider for NoSnapshots {
    fn session(&self) -> Box<dyn SnapshotSession> {
        panic!("a snapshot was requested");
    }
}

/// Panics unless the backup of the disk is refused because of where the repository is.
fn assert_refused(disk: u32, way: &str, repository: &Path, id: ObjectId) {
    let opened = Repository::open(repository).unwrap();
    assert_eq!(opened.id(), id, "{way} leads elsewhere");
    let run = Run {
        devices: &Devices::default(),
        disk,
        snapshots: &NoSnapshots,
        repository: &opened,
    };

    let result = run.start(&[]);

    println!("{way}, {}: {result:?}", repository.display());
    let Err(Error::InvalidArgument { detail }) = result else {
        panic!("{way}: {result:?}");
    };
    // Not that its place is unknown.
    let expected = "the repository is on a volume that is to be stored";
    assert_eq!(detail, expected, "{way}");
    let backups = opened.backups().unwrap();
    assert!(backups.valid.is_empty() && backups.damaged.is_empty());
}

/// Every way to a folder on the volume of `disk`, which has a letter.
fn check_every_way(disk: &Disk, number: u32) {
    let letter = disk.letter_root().unwrap();
    let id = new_repository(&letter).id();
    let repository = letter.join("repository");
    let elsewhere = Folder::new("ways");
    let link = elsewhere.path().join("junction");
    junction(&repository, &link);
    let share = Share::new(&repository);
    let administrative = Share::administrative(&letter);
    let ways: [(&str, PathBuf); 5] = [
        ("drive letter", repository.clone()),
        ("volume path", disk.root().unwrap().join("repository")),
        ("junction", link),
        ("loopback share", share.path().to_owned()),
        (
            "administrative share",
            administrative.path().join("repository"),
        ),
    ];
    for (way, path) in ways {
        assert_refused(number, way, &path, id);
    }
}

/// A repository in a second image, whose file lies on the volume of `disk`.
fn check_image_inside(harness: &Harness, outer: &Vhdx, disk: &Disk) {
    let folder = harness.folder_for_volume().unwrap();
    disk.change(Kind::Mount(&folder)).unwrap();
    let inner = harness.create_inside("inner", outer).unwrap();
    inner.attach().unwrap();
    let inner_disk = Disk::of(&inner).unwrap();
    inner_disk.change(Kind::Format).unwrap();
    let root = inner_disk.root().unwrap();
    let id = new_repository(&root).id();
    let repository = root.join("repository");
    let number = outer.disk_number().unwrap();
    assert_refused(number, "virtual disk", &repository, id);
}

/// AC-13.
#[test]
fn repository_on_the_source_is_refused() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("source", 1, 512).unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    let new = NewVolume {
        start_mib: None,
        mib: None,
        file_system: FileSystem::Ntfs { cluster_size: 4096 },
    };
    disk.change(Kind::AddVolume(new)).unwrap();
    disk.change(Kind::AssignLetter).unwrap();

    check_every_way(&disk, vhdx.disk_number().unwrap());
    check_image_inside(&harness, &vhdx, &disk);
}
