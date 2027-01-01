//! The program on a real disk. That is an image of the harness, which refuses every computer other
//! than a hosted runner.
#![cfg(windows)]

#[path = "../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ledger;
#[path = "../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod vhdx;

use std::process::Command;

use vhdx::disks::{Disk, Kind};
use vhdx::volumes::{FileSystem, NewVolume};
use vhdx::{Harness, windows_disks};

/// AC-28.
#[test]
fn cli_lists_disks() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("list", 1, 512).unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    let volumes = [
        (Some(300), FileSystem::Ntfs { cluster_size: 4096 }),
        (None, FileSystem::Fat32),
    ];
    for (mib, file_system) in volumes {
        let new = NewVolume { mib, file_system };
        disk.change(Kind::AddVolume(new)).unwrap();
    }

    let program = env!("CARGO_BIN_EXE_skugga");
    let output = Command::new(program).arg("disks").output().unwrap();
    let [stdout, stderr] = [output.stdout, output.stderr].map(|it| String::from_utf8(it).unwrap());
    println!("{stdout}{stderr}");

    assert!(output.status.success(), "{:?}", output.status);
    for text in [&stdout, &stderr] {
        assert!(text.chars().all(|it| it == '\n' || !it.is_control()));
    }
    expect_all_disks(&stdout, &stderr);
    expect_partitions(&stdout, vhdx.disk_number().unwrap());
}

/// Whatever disks the computer has.
fn expect_all_disks(stdout: &str, stderr: &str) {
    let has = |text: &str, start: &str| text.lines().any(|line| line.starts_with(start));
    for number in windows_disks::existing_disks().unwrap() {
        let is_listed = has(stdout, &format!("disk {number}: "));
        let is_unreadable = has(stderr, &format!("warning: disk {number}: "));
        assert!(is_listed != is_unreadable, "disk {number}");
    }
}

/// Of the disk of the test. Windows has added a reserved one.
fn expect_partitions(stdout: &str, disk: u32) {
    let first = format!("disk {disk}: {} bytes, 512 bytes per sector", 1 << 30);
    let mut lines = stdout.lines().skip_while(|line| *line != first).skip(1);
    assert!(lines.next().unwrap().starts_with("  model: "));
    assert!(lines.next().unwrap().starts_with("  serial number: "));
    let partitions: Vec<_> = lines.take_while(|line| line.starts_with("  ")).collect();
    let [reserved, ntfs, fat] = partitions[..] else {
        panic!("{partitions:?}");
    };
    assert!(reserved.starts_with("  partition 1: "), "{reserved}");
    assert!(reserved.contains(" bytes, no volume: "), "{reserved}");
    let expected = format!("  partition 2: {} bytes, NTFS, BitLocker off: ", 300 << 20);
    assert!(ntfs.starts_with(&expected), "{ntfs}");
    assert!(fat.starts_with("  partition 3: "), "{fat}");
    assert!(fat.contains(" bytes, FAT32, BitLocker off: "), "{fat}");
}
