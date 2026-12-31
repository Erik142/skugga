//! The guard finds the disks of the repository, whatever way leads to it (write-guard BR-08). The
//! disks are images of the harness, so this runs only on a hosted runner. Nothing here writes to an
//! authorised disk.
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
#[path = "common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;
#[path = "common/vhdx.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod vhdx;

use std::path::{Path, PathBuf};
use std::{fs, io};

use skugga_guard::{
    AuthorisedDisk, Error, Operation, Place, Reason, RepositoryPlace, authorize, check,
};
use skugga_repo::Repository;

use common::fixture::{back_up, create, files, noise_chunks};
use common::links::junction;
use disks::{Disk, Kind};
use share::{MappedDrive, Share};
use vhdx::{Harness, Vhdx};

type Id = [u8; 16];

fn read_id(path: &Path) -> io::Result<Option<Id>> {
    match Repository::open(path) {
        Ok(repository) => Ok(Some(*repository.id().as_bytes())),
        Err(skugga_repo::Error::NotARepository) => Ok(None),
        Err(error) => Err(io::Error::other(error)),
    }
}

/// Makes a repository with one backup.
fn new_repository(path: &Path) -> Id {
    let repository = create(path, 0);
    back_up(&repository, "backup", &noise_chunks(0..3)).unwrap();
    *repository.id().as_bytes()
}

/// Asks for a disk, for an operation that uses the repository with this path and id.
fn request(disk: u32, path: &Path, id: Id) -> Result<AuthorisedDisk, Error> {
    let path = path.to_owned();
    let place = RepositoryPlace { path, id, read_id };
    authorize(disk, &Operation::new(place))
}

fn assert_refused(disk: u32, path: &Path, id: Id) {
    let path_name = path.display();
    match request(disk, path, id) {
        Err(Error::GuardRefused(refused)) => {
            println!("{path_name}: {refused}");
            let expected = Reason::Protected(Place::Repository);
            assert_eq!(refused.reason, expected, "{path_name}");
        }
        result => panic!("{path_name}: {result:?}"),
    }
}

fn assert_authorised(disk: u32, path: &Path, id: Id) {
    match request(disk, path, id) {
        Ok(authorised) => assert_eq!(authorised.number(), disk),
        Err(error) => panic!("{}: {error}", path.display()),
    }
}

/// Attaches an image, and gives it a volume with a letter.
fn formatted<'a>(vhdx: &'a Vhdx) -> Disk<'a> {
    vhdx.attach().unwrap();
    let disk = Disk::of(vhdx).unwrap();
    disk.change(Kind::Format).unwrap();
    disk.change(Kind::AssignLetter).unwrap();
    disk
}

/// Every way of AC-15 to a repository on the volume of `disk`.
fn check_every_way(disk: &Disk, number: u32) {
    let letter = disk.letter_root().unwrap();
    let repository = letter.join("repository");
    let id = new_repository(&repository);
    let elsewhere = tempfile::tempdir().unwrap();
    let mounted = elsewhere.path().join("mounted");
    fs::create_dir(&mounted).unwrap();
    disk.change(Kind::Mount(&mounted)).unwrap();
    let link = elsewhere.path().join("junction");
    junction(&repository, &link);
    let share = Share::new(&repository);
    let drive = MappedDrive::new(&share);
    let administrative = Share::administrative(&letter);
    let ways: [(&str, PathBuf); 7] = [
        ("drive letter", repository.clone()),
        ("volume GUID", disk.root().unwrap().join("repository")),
        ("mount point", mounted.join("repository")),
        ("junction", link),
        ("mapped drive", drive.root()),
        ("loopback share", share.path().to_owned()),
        (
            "administrative share",
            administrative.path().join("repository"),
        ),
    ];

    let before = files(&repository);
    for (way, path) in ways {
        println!("{way}");
        // Shows that the path leads to the repository.
        assert_eq!(read_id(&path).unwrap(), Some(id), "{way}");
        assert_refused(number, &path, id);
        assert!(files(&repository) == before, "{way}");
    }
}

/// A repository in a second image, whose file lies on the volume of `disk`.
fn check_image_inside(harness: &Harness, outer: &Vhdx, disk: &Disk) {
    let number = outer.disk_number().unwrap();
    let folder = harness.folder_for_volume().unwrap();
    disk.change(Kind::Mount(&folder)).unwrap();
    let inner = harness.create_inside("inner", outer).unwrap();
    let inner_disk = formatted(&inner);
    let repository = inner_disk.root().unwrap().join("repository");
    let id = new_repository(&repository);

    let before = files(&repository);
    assert_refused(inner.disk_number().unwrap(), &repository, id);
    assert_refused(number, &repository, id);
    assert!(files(&repository) == before);
}

/// Write-guard AC-15.
#[test]
fn repository_on_the_target_is_refused() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_large("outer").unwrap();
    let disk = formatted(&vhdx);
    let number = vhdx.disk_number().unwrap();
    // So nothing but the repository is the reason.
    check(number).unwrap();

    check_every_way(&disk, number);
    check_image_inside(&harness, &vhdx, &disk);
}

/// Write-guard AC-16.
#[test]
fn repository_elsewhere_does_not_protect_the_target() {
    let harness = Harness::start().unwrap();
    let images = ["home", "target"].map(|name| harness.create(name).unwrap());
    let disks = images.each_ref().map(|image| formatted(image));
    let [home, target] = images.each_ref().map(|image| image.disk_number().unwrap());
    let [own, other] = disks.map(|disk| disk.letter_root().unwrap().join("repository"));
    let id = new_repository(&own);
    let other_id = new_repository(&other);

    let own_share = Share::new(&own);
    for path in [&own, own_share.path()] {
        assert_authorised(target, path, id);
        // Shows that the repository was found, and not taken for one on another computer.
        assert_refused(home, path, id);
    }

    // The share has the same name as one of this computer, but another repository is in that.
    let other_share = Share::new(&other);
    let path = other_share.path_on("no-such-server-for-tests.invalid");
    println!("{}", fs::metadata(&path).unwrap_err());
    assert_authorised(target, &path, id);
    assert_refused(target, &path, other_id);
}
