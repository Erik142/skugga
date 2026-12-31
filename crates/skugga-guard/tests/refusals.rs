//! Disks that the guard refuses, on the real Windows of a runner. No test here asks for write
//! access to a disk, and each needs the harness, which refuses every other computer.
#![cfg(windows)]

#[path = "../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod ledger;
#[path = "../../skugga-repo/tests/common/programs.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod programs;
#[path = "../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod vhdx;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::{OpenOptionsExt, symlink_file};
use std::time::{Duration, Instant};
use std::{env, io};

use skugga_guard::{Error, Grant, GuardRefused, Operation, Reason, RepositoryPlace, authorize};
use vhdx::{Harness, existing_disks};

/// Of a decision (write-guard NFR-02).
const LIMIT: Duration = Duration::from_secs(5);
const MIB: u64 = 1 << 20;

/// For a repository on a disk that the runner had before the test.
fn request(disk: u32) -> Result<Grant, Error> {
    let operation = Operation::new(RepositoryPlace {
        path: env::temp_dir(),
        id: [0; 16],
        read_id: |_| Err(io::ErrorKind::Unsupported.into()),
    });
    let started = Instant::now();
    let result = authorize(disk, &operation);
    let time = started.elapsed();
    println!("disk {disk}, {} ms: {result:?}", time.as_millis());
    assert!(time <= LIMIT, "disk {disk}: {time:?}");
    result
}

/// The condition that the disk was refused for.
fn reason(disk: u32) -> Reason {
    let error = request(disk).unwrap_err();
    let Error::GuardRefused(GuardRefused {
        disk: named,
        reason,
    }) = error
    else {
        panic!("disk {disk}: {error:?}");
    };
    assert_eq!(named, disk);
    reason
}

/// Shows that a later refusal has the reason that the test gave it.
fn assert_authorised(disk: u32, case: &str) {
    match request(disk) {
        Ok(grant) => assert_eq!(grant.disk(), disk, "{case}"),
        Err(error) => panic!("{case}: {error}"),
    }
}

/// For reading only.
fn open(disk: u32) -> File {
    const FILE_READ_DATA: u32 = 1;
    let path = format!(r"\\.\PhysicalDrive{disk}");
    let mut options = OpenOptions::new();
    options.access_mode(FILE_READ_DATA).open(path).unwrap()
}

fn read(disk: &mut File, start: u64, length: u64) -> Vec<u8> {
    let mut content = vec![0; usize::try_from(length).unwrap()];
    disk.seek(SeekFrom::Start(start)).unwrap();
    disk.read_exact(&mut content).unwrap();
    content
}

/// Attributes, and the first and last MiB.
fn state(disk: u32) -> (u64, [Vec<u8>; 2]) {
    let mut disk = open(disk);
    let size = skugga_os::disk::size(&disk).unwrap();
    let attributes = skugga_os::disk::attributes(&disk).unwrap();
    let ends = [0, size - MIB].map(|start| read(&mut disk, start, MIB));
    (attributes, ends)
}

fn content(disk: u32) -> Vec<u8> {
    let mut disk = open(disk);
    let size = skugga_os::disk::size(&disk).unwrap();
    read(&mut disk, 0, size)
}

/// Write-guard AC-06.
#[test]
fn refuses_every_disk_of_the_machine() {
    // While it exists, no other test has a disk.
    let _harness = Harness::start().unwrap();
    let disks = existing_disks().unwrap();
    assert!(!disks.is_empty());
    for disk in disks {
        let before = state(disk);
        assert_eq!(reason(disk), Reason::PhysicalDisk, "disk {disk}");
        assert!(state(disk) == before, "disk {disk} has changed");
    }
}

/// Write-guard AC-07.
#[test]
fn refuses_vhdx_that_is_not_in_the_ledger() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_unlisted("unlisted").unwrap();
    vhdx.attach().unwrap();
    let disk = vhdx.disk_number().unwrap();
    let before = content(disk);
    assert_eq!(reason(disk), Reason::NotInLedger);
    assert!(content(disk) == before, "the content has changed");
}

/// Write-guard AC-09.
#[test]
fn refuses_replaced_backing_file() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("replaced").unwrap();
    vhdx.attach().unwrap();
    assert_authorised(vhdx.disk_number().unwrap(), "not replaced");

    vhdx.replace().unwrap();
    vhdx.attach().unwrap();
    assert_eq!(reason(vhdx.disk_number().unwrap()), Reason::NotInLedger);
}

/// Write-guard AC-10. The child is in the ledger too, so only its parent is wrong.
#[test]
fn refuses_differencing_disk() {
    let harness = Harness::start().unwrap();
    let parent = harness.create("parent").unwrap();
    let child = harness.create_child("child", &parent).unwrap();
    child.attach().unwrap();
    let disk = child.disk_number().unwrap();
    assert_eq!(reason(disk), Reason::DifferencingDisk);
}

/// Write-guard AC-12.
#[test]
fn ledger_must_be_a_real_file() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create("listed").unwrap();
    vhdx.attach().unwrap();
    let disk = vhdx.disk_number().unwrap();
    assert_authorised(disk, "unchanged");

    let aside = harness.set_ledger_aside().unwrap();
    assert_eq!(reason(disk), Reason::NotInLedger, "missing");
    let intact = fs::read(aside.real()).unwrap();
    aside.put(&intact).unwrap();
    assert_authorised(disk, "a copy");
    aside.put(&intact[..intact.len() - 1]).unwrap();
    assert_eq!(reason(disk), Reason::NotInLedger, "damaged");
    aside.clear().unwrap();
    symlink_file(aside.real(), aside.place()).unwrap();
    assert_eq!(fs::read(aside.place()).unwrap(), intact);
    assert_eq!(reason(disk), Reason::NotInLedger, "a link");
    drop(aside);
    assert_authorised(disk, "restored");
}

#[test]
fn disk_9999_is_an_invalid_argument() {
    let _harness = Harness::start().unwrap();
    let error = request(9999).unwrap_err();
    let is_expected = matches!(error, Error::InvalidArgument { disk: 9999 });
    assert!(is_expected, "{error:?}");
}
