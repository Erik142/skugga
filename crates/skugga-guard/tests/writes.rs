//! Writes to disks that the guard authorised, on the real Windows of a runner. Every disk here is
//! an image of the harness, which refuses every other computer.
#![cfg(windows)]

#[path = "common/disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod disk;
#[path = "../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod ledger;
#[path = "../../skugga-repo/tests/common/programs.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod programs;
#[path = "../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod vhdx;

use disk::{content, restore, state};
use skugga_guard::{AuthorisedDisk, Error, authorize};
use vhdx::{Harness, Vhdx};

/// `DISK_ATTRIBUTE_OFFLINE`.
const OFFLINE: u64 = 1;

fn attached<'a>(harness: &'a Harness, name: &str) -> Vhdx<'a> {
    let vhdx = harness.create(name).unwrap();
    vhdx.attach().unwrap();
    vhdx
}

/// Writes one sector in the middle of the disk, and returns what the disk must have now.
fn write_sector(disk: &mut AuthorisedDisk, mut content: Vec<u8>) -> Vec<u8> {
    let sector_size = usize::try_from(disk.identity().sector_size).unwrap();
    let start = content.len() / sector_size / 2 * sector_size;
    let sector = &mut content[start..start + sector_size];
    for (byte, value) in sector.iter_mut().zip((1..=u8::MAX).cycle()) {
        *byte = value;
    }
    disk.write_at(u64::try_from(start).unwrap(), sector)
        .unwrap();
    content
}

/// Write-guard AC-08.
#[test]
fn writes_to_a_ledger_vhdx() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "written");
    let number = vhdx.disk_number().unwrap();
    let before = content(number);

    let mut disk = authorize(number, &restore()).unwrap();
    let expected = write_sector(&mut disk, before.clone());
    drop(disk);

    assert!(expected != before, "the sector had this content already");
    assert!(content(number) == expected, "not only the sector changed");
}

#[test]
fn detached_disk_is_not_written() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "detached");
    let number = vhdx.disk_number().unwrap();
    let before = content(number);
    let mut disk = authorize(number, &restore()).unwrap();

    vhdx.detach().unwrap();
    for result in [disk.take_offline(), disk.write_at(0, &[1; 4096])] {
        println!("{result:?}");
        assert!(matches!(result, Err(Error::GuardRefused(_))), "{result:?}");
    }
    drop(disk);

    vhdx.attach().unwrap();
    let number = vhdx.disk_number().unwrap();
    assert!(content(number) == before, "the content has changed");
}

/// It can still be examined and written then, which a restore does next.
#[test]
fn authorised_disk_can_be_taken_offline() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "offline");
    let number = vhdx.disk_number().unwrap();
    let before = content(number);
    let (online, _) = state(number);
    assert_eq!(online & OFFLINE, 0);

    let mut disk = authorize(number, &restore()).unwrap();
    disk.take_offline().unwrap();
    let (offline, _) = state(number);
    assert_eq!(offline, online | OFFLINE);
    let expected = write_sector(&mut disk, before);
    drop(disk);

    assert_eq!(state(number).0, offline, "after the write");
    assert!(content(number) == expected, "not only the sector changed");
}
