//! A mount point instead of a directory of the repository (windows-storage AC-09).

#[path = "../common/disks.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod disks;
#[path = "../common/ledger.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ledger;
#[path = "../common/programs.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod programs;
#[path = "../common/vhdx.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod vhdx;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use skugga_repo::storage::ObjectName;

use super::common::fixture::files;
use super::common::pruned::pack_ids;
use super::common::tombstoned::path;
use super::{Victim, assert_refused, without_blobs};
use disks::{Disk, Kind};
use vhdx::Harness;

/// The volume of a disk image in place of `packs/`, with the packs of another repository.
pub fn check_mount_point() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("mounted").unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    disk.change(Kind::Format).unwrap();
    let volume = disk.root().unwrap();
    let victim = Victim::new();
    // One of them is enough to show that the volume holds a repository file.
    let pack = pack_ids(victim.root())[0];
    let pack = path(victim.root(), ObjectName::Pack(pack));
    let below = pack.strip_prefix(victim.root().join("packs")).unwrap();
    fs::create_dir(volume.join(below.parent().unwrap())).unwrap();
    fs::copy(&pack, volume.join(below)).unwrap();
    let before = files_of_volume(&volume);

    let (dir, repository) = without_blobs();
    let packs = dir.path().join("packs");
    fs::create_dir(&packs).unwrap();
    disk.change(Kind::Mount(&packs)).unwrap();
    assert!(packs.join(below).is_file(), "the volume is not mounted");

    let session = repository.start_session(&Default::default());

    assert_refused(session.map(drop), "mount point");
    assert!(files_of_volume(&volume) == before, "mount point");
}

/// Everything at the top of a volume, with the files below each folder.
fn files_of_volume(root: &Path) -> BTreeMap<PathBuf, BTreeMap<PathBuf, Vec<u8>>> {
    let entries = fs::read_dir(root).unwrap().map(|entry| entry.unwrap());
    // Windows makes this folder when it likes, and nobody else can read it.
    let entries = entries.filter(|entry| entry.file_name() != "System Volume Information");
    let below = |path: PathBuf| match path.is_dir() {
        true => (path.clone(), files(&path)),
        false => (
            path.clone(),
            [(path.clone(), fs::read(&path).unwrap())].into(),
        ),
    };
    entries.map(|entry| below(entry.path())).collect()
}
