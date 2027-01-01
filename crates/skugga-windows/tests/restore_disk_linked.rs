//! A repository whose packs are behind a link, which can lead to the disk that is to be restored
//! (write-guard BR-02, BR-08; disk-restore FR-12). The disk is an image of the harness, which refuses
//! every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-repo/tests/common/links.rs"]
#[allow(dead_code, reason = "shared with the tests of the repository")]
mod links;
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

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use common::damaging::first_records;
use common::folder::Folder;
use common::restoring::{back_up, restore_to};
use common::run::new_repository;
use common::used_disk::UsedDisk;
use common::vhdx::Harness;
use common::vhdx::disks::{Disk, Kind};
use links::{junction, remove_directory_link, symlink};
use skugga_engine::Error;
use skugga_engine::progress::Progress;
use skugga_engine::source::MemorySource;
use skugga_guard::{Place, Reason};
use skugga_repo::error::{MissingObject, StorageOp};
use skugga_repo::storage::ObjectName;

/// Windows may need a moment to give a volume its letter again.
const LIMIT: Duration = Duration::from_secs(60);

/// The path of a pack below `packs/`.
fn below_packs(pack: ObjectName) -> PathBuf {
    let path = PathBuf::from(pack.to_string());
    path.strip_prefix("packs").unwrap().to_owned()
}

/// Gives the volume a letter, and copies the pack to it. Returns the folder that has it.
fn copy_to_volume(disk: &Disk, packs: &Path, pack: &Path) -> PathBuf {
    disk.change(Kind::AssignLetter).unwrap();
    let copies = disk.letter_root().unwrap().join("packs");
    let copy = copies.join(pack);
    fs::create_dir_all(copy.parent().unwrap()).unwrap();
    fs::copy(packs.join(pack), &copy).unwrap();
    let copy = File::options().write(true).open(copy).unwrap();
    copy.sync_all().unwrap();
    copies
}

fn wait_for(path: &Path) {
    let started = Instant::now();
    while let Err(error) = fs::metadata(path) {
        assert!(started.elapsed() < LIMIT, "{}: {error}", path.display());
        thread::sleep(Duration::from_millis(200));
    }
}

fn expect_protected(result: Result<(), Error>, case: &str) {
    let expected = Reason::Protected(Place::Repository).to_string();
    assert!(
        matches!(&result, Err(Error::GuardRefused { reason, .. }) if *reason == expected),
        "{case}: {result:?}"
    );
}

/// The pack is seen by the checks, and gone once the disk is offline.
fn expect_noticed(result: Result<(), Error>, pack: ObjectName) {
    let is_expected = match &result {
        Err(Error::Missing { object }) => *object == MissingObject::File(pack),
        // What Windows says about a volume that is gone.
        Err(Error::Storage { op, .. }) => *op == StorageOp::Len,
        _ => false,
    };
    assert!(is_expected, "linked pack: {result:?}");
}

#[test]
fn linked_packs_on_the_target_are_not_overwritten() {
    let harness = Harness::start().unwrap();
    let folder = Folder::new("linked");
    let repository = new_repository(folder.path());
    let backup = back_up(&MemorySource::new(synthetic::small().0.bytes), &repository);
    let packs = repository.directory().unwrap().join("packs");
    let [_, record] = first_records(&repository, &backup);
    // The only one.
    let pack = below_packs(record.pack);
    let vhdx = harness.create("linked").unwrap();
    let mut on_target = PathBuf::new();
    let used = UsedDisk::holding(&vhdx, |disk| {
        on_target = copy_to_volume(disk, &packs, &pack);
    });
    wait_for(&on_target.join(&pack));
    let restore = || restore_to(&repository, &backup, used.number, &|_: Progress| {}).map(drop);
    // Out of the way of the links.
    let kept = folder.path().join("kept");
    fs::rename(&packs, &kept).unwrap();

    junction(&on_target, &packs);
    wait_for(&packs.join(&pack));
    expect_protected(restore(), "packs");
    used.expect_untouched(folder.path(), "packs");
    remove_directory_link(&packs);

    fs::create_dir(&packs).unwrap();
    let first_folder = pack.parent().unwrap();
    junction(&on_target.join(first_folder), &packs.join(first_folder));
    wait_for(&packs.join(&pack));
    expect_protected(restore(), "one folder of packs");
    used.expect_untouched(folder.path(), "one folder of packs");
    remove_directory_link(&packs.join(first_folder));

    fs::create_dir(packs.join(first_folder)).unwrap();
    symlink(&on_target.join(&pack), &packs.join(&pack));
    wait_for(&packs.join(&pack));
    expect_noticed(restore(), record.pack);
    used.expect_untouched(folder.path(), "one pack");

    // Links to another disk are no obstacle.
    fs::remove_dir_all(&packs).unwrap();
    junction(&kept, &packs);
    restore().unwrap();
}
