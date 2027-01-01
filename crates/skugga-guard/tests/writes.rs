//! Writes to disks that the guard authorised, on the real Windows of a runner. Every disk here is
//! an image of the harness, which refuses every other computer.
#![cfg(windows)]

#[path = "common/disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod disk;
#[path = "../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod ledger;
#[path = "../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod vhdx;

use std::time::{Duration, Instant};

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

/// Larger than what one call to Windows transfers, and with a buffer whose address is not aligned.
#[test]
fn authorised_disk_reads_back_what_it_wrote() {
    const LEN: usize = (2 << 20) + 4096;
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "read-back");
    let number = vhdx.disk_number().unwrap();
    let mut expected = content(number);
    let attributes = state(number).0;
    let data: Vec<u8> = (1..=251).cycle().take(1 + LEN).collect();

    let mut disk = authorize(number, &restore()).unwrap();
    println!("{:?}, online: {}", disk.model(), disk.was_online());
    assert!(disk.was_online());
    // The start, somewhere, and the end.
    for start in [0, 12 << 20, expected.len() - LEN] {
        let offset = u64::try_from(start).unwrap();
        disk.write_at(offset, &data[1..]).unwrap();
        disk.flush().unwrap();
        let mut read = vec![0; 1 + LEN];
        disk.read_at(offset, &mut read[1..]).unwrap();
        assert!(read[1..] == data[1..], "at {start}");
        expected[start..start + LEN].copy_from_slice(&data[1..]);
    }
    disk.reread_table().unwrap();
    drop(disk);

    assert_eq!(state(number).0, attributes);
    assert!(
        content(number) == expected,
        "not only these sectors changed"
    );
}

/// Disk-restore FR-09 and FR-12.
#[test]
fn authorised_disk_can_return_online() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "online");
    let number = vhdx.disk_number().unwrap();
    let before = content(number);
    let (online, _) = state(number);

    let mut disk = authorize(number, &restore()).unwrap();
    disk.take_offline().unwrap();
    assert_eq!(state(number).0, online | OFFLINE);
    disk.bring_online().unwrap();
    assert_eq!(state(number).0, online);
    assert!(content(number) == before, "the content has changed");

    disk.take_offline().unwrap();
    let expected = write_sector(&mut disk, before);
    let error = disk.bring_online().unwrap_err();
    assert!(matches!(error, Error::StaysOffline { .. }), "{error:?}");
    drop(disk);
    assert_eq!(state(number).0, online | OFFLINE);
    assert!(content(number) == expected, "not only the sector changed");

    let disk = authorize(number, &restore()).unwrap();
    assert!(!disk.was_online());
}

/// Disk-restore FR-21, in one process.
#[test]
fn disk_in_use_is_refused_until_it_is_dropped() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness, "in-use");
    let number = vhdx.disk_number().unwrap();
    let first = authorize(number, &restore()).unwrap();

    let started = Instant::now();
    let error = authorize(number, &restore()).unwrap_err();
    let time = started.elapsed();
    assert!(matches!(error, Error::InUse { .. }), "{error:?}");
    assert!(time < Duration::from_secs(1), "{time:?}");
    skugga_guard::check(number).unwrap();

    drop(first);
    authorize(number, &restore()).unwrap();
}
