//! A repository on this computer that is reached through a share name which this computer does not
//! know, as one of a DFS namespace (disk-restore FR-22). Disks, volumes and SMB are real; only the
//! name is hidden. The disks are images of the harness, which refuses every computer other than a
//! hosted runner. Nothing here writes to an authorised disk.

#[path = "../../../tests/common/disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod disk;
#[path = "../../../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod ledger;
#[path = "../../../../skugga-repo/tests/common/links.rs"]
#[allow(dead_code, reason = "shared with the tests of the repository")]
mod links;
#[path = "../../../../skugga-repo/tests/common/share.rs"]
#[allow(dead_code, reason = "shared with the tests of the repository")]
mod share;
#[path = "../../../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod vhdx;

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

use skugga_os::BackingImage;

use super::*;
use crate::facts::BusType;
use crate::places::{FolderEntry, VolumeName};
use disk::content;
use links::junction;
use share::Share;
use vhdx::disks::{Disk as HarnessDisk, Kind};
use vhdx::volumes::{FileSystem, NewVolume};
use vhdx::{Harness, Vhdx};

const ID: [u8; 16] = [4; 16];
const CONFIGURATION: &str = "repo.cfg";
const FOLDERS: [&str; 5] = ["packs", "index", "manifests", "tombstones", "locks"];
const PACK: &str = "pack";
/// FAT marks a volume as clean 5 seconds after the last write to it.
const QUIET: Duration = Duration::from_secs(6);
/// Windows may need a moment to write to a volume that it has found.
const SETTLED_LIMIT: Duration = Duration::from_secs(60);

/// This computer, but it says that it has no share of this name.
#[derive(Clone)]
struct WithoutShare(String);

impl Computer for WithoutShare {
    fn windows_folder(&self) -> io::Result<String> {
        ThisComputer.windows_folder()
    }

    fn system_partition(&self) -> io::Result<String> {
        ThisComputer.system_partition()
    }

    fn page_files(&self) -> io::Result<Vec<String>> {
        ThisComputer.page_files()
    }

    fn disks_of(&self, volume: &VolumeName) -> io::Result<Vec<u32>> {
        ThisComputer.disks_of(volume)
    }

    fn bus_type(&self, disk: u32) -> io::Result<BusType> {
        ThisComputer.bus_type(disk)
    }

    fn backing_images(&self, disk: u32) -> io::Result<Vec<BackingImage>> {
        Computer::backing_images(&ThisComputer, disk)
    }

    fn final_path(&self, folder: &Path) -> io::Result<String> {
        ThisComputer.final_path(folder)
    }

    fn entries(&self, folder: &Path) -> io::Result<Vec<FolderEntry>> {
        ThisComputer.entries(folder)
    }

    fn shared_folder(&self, name: &str) -> io::Result<Option<String>> {
        if name.eq_ignore_ascii_case(&self.0) {
            return Ok(None);
        }
        ThisComputer.shared_folder(name)
    }
}

impl DiskLocks for WithoutShare {
    fn lock(&self, disk: u32) -> io::Result<Option<Box<dyn Send + Sync>>> {
        ThisComputer.lock(disk)
    }
}

/// Attaches an image, and gives it a volume.
fn with_volume<'a>(vhdx: &'a Vhdx, file_system: FileSystem) -> HarnessDisk<'a> {
    vhdx.attach().unwrap();
    let disk = HarnessDisk::of(vhdx).unwrap();
    let volume = NewVolume {
        start_mib: None,
        mib: None,
        file_system,
    };
    disk.change(Kind::AddVolume(volume)).unwrap();
    disk
}

fn write(path: &Path, bytes: &[u8]) {
    let mut file = File::create_new(path).unwrap();
    file.write_all(bytes).unwrap();
    file.sync_all().unwrap();
}

/// What the guard looks at of a repository, on the volume of `disk`, which gets a letter for it,
/// because only a path with one can be shared.
fn new_repository(disk: &HarnessDisk) -> PathBuf {
    disk.change(Kind::AssignLetter).unwrap();
    let repository = disk.letter_root().unwrap().join("repository");
    for folder in FOLDERS {
        fs::create_dir_all(repository.join(folder)).unwrap();
    }
    write(&repository.join(CONFIGURATION), &ID);
    repository
}

fn read_id(folder: &Path) -> io::Result<Option<[u8; 16]>> {
    match fs::read(folder.join(CONFIGURATION)) {
        Ok(bytes) => Ok(bytes.try_into().ok()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Waits until Windows no longer writes to the disk.
fn settled_content(disk: u32) -> Vec<u8> {
    let started = Instant::now();
    let mut latest = content(disk);
    while started.elapsed() < SETTLED_LIMIT {
        thread::sleep(QUIET);
        let previous = std::mem::replace(&mut latest, content(disk));
        if previous == latest {
            return latest;
        }
    }
    panic!("disk {disk} keeps changing");
}

/// Asks for the disk, for a restore from the shared repository.
fn request_without_name(disk: u32, share: &Share) -> Result<AuthorisedDisk, Error> {
    let path = share.path().to_owned();
    let name = path.to_str().unwrap().rsplit('\\').next().unwrap();
    let computer = WithoutShare(name.to_owned());
    let operation = Operation::restore(RepositoryPlace {
        path,
        id: ID,
        read_id,
    });
    let decision = Decision::new(disk, computer, Some(&operation));
    decision.authorise(
        move || OpenDisk::new(disk),
        move || OpenDisk::for_writing(disk),
    )
}

fn expect_protected(disk: u32, share: &Share) {
    // Shows that the path leads to the repository.
    assert_eq!(read_id(share.path()).unwrap(), Some(ID));
    let before = settled_content(disk);

    match request_without_name(disk, share) {
        Err(Error::GuardRefused(refused)) => {
            println!("{refused}");
            assert_eq!(refused.reason, Reason::Protected(Place::Repository));
        }
        result => panic!("disk {disk} holds the repository, but: {result:?}"),
    }

    assert!(content(disk) == before, "disk {disk} has changed");
}

/// Disk-restore AC-23. The volume has FAT32, because NTFS writes to its log at any time.
#[test]
fn repository_behind_an_unknown_share_name_is_protected() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("repository").unwrap();
    let disk = with_volume(&vhdx, FileSystem::Fat32);
    let share = Share::new(&new_repository(&disk));

    expect_protected(vhdx.disk_number().unwrap(), &share);
}

/// Disk-restore AC-25. Only NTFS can have the junction, and only the other disk is compared.
#[test]
fn linked_folder_behind_an_unknown_share_name_is_protected() {
    let harness = Harness::start().unwrap();
    let [home, linked] = ["repository", "packs"].map(|name| harness.create(name).unwrap());
    let home_disk = with_volume(&home, FileSystem::Ntfs { cluster_size: 4096 });
    let linked_disk = with_volume(&linked, FileSystem::Fat32);
    let repository = new_repository(&home_disk);
    let elsewhere = linked_disk.root().unwrap().join("packs");
    fs::create_dir(&elsewhere).unwrap();
    write(&elsewhere.join(PACK), b"content");
    let packs = repository.join("packs");
    fs::remove_dir(&packs).unwrap();
    junction(&elsewhere, &packs);
    let share = Share::new(&repository);
    // Shows that the server follows the junction to the other disk.
    let pack = share.path().join("packs").join(PACK);
    assert_eq!(fs::read(pack).unwrap(), b"content");

    expect_protected(linked.disk_number().unwrap(), &share);
}
