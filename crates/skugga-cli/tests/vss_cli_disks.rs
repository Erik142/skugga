//! The program on a real disk. That is an image of the harness, which refuses every computer other
//! than a hosted runner.
#![cfg(windows)]

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ledger;
#[allow(dead_code, reason = "shared with other tests")]
mod support;
#[path = "../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod vhdx;

use std::fs;
use std::process::Command;

use support::Workspace;
use vhdx::disks::{Disk, Kind};
use vhdx::volumes::{FileSystem, NewVolume};
use vhdx::{Harness, Vhdx, windows_disks};

/// The disk of an image with an NTFS volume of 1 GiB, and a FAT32 volume behind it.
fn prepared<'a>(harness: &'a Harness, name: &str) -> Vhdx<'a> {
    let vhdx = harness.create_sized(name, 2, 512).unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    for (mib, file_system) in [
        (Some(1 << 10), FileSystem::Ntfs { cluster_size: 4096 }),
        (None, FileSystem::Fat32),
    ] {
        let new = NewVolume {
            start_mib: None,
            mib,
            file_system,
        };
        disk.change(Kind::AddVolume(new)).unwrap();
    }
    let numbers = (0..1_u32 << 18).flat_map(u32::to_le_bytes);
    let content: Vec<_> = numbers.collect();
    fs::write(disk.root().unwrap().join("file"), content).unwrap();
    vhdx
}

/// AC-28.
#[test]
fn cli_lists_disks() {
    let harness = Harness::start().unwrap();
    let vhdx = prepared(&harness, "list");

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

/// AC-30, with the assertions of image-backup AC-19.
#[test]
fn cli_says_reused_chunks_of_a_disk_were_not_read() {
    let harness = Harness::start().unwrap();
    let vhdx = prepared(&harness, "reused");
    let number = vhdx.disk_number().unwrap().to_string();
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();

    let refused = workspace.run([&"backup", &"--disk", &number]);
    assert_eq!(refused.code, Some(1), "{refused:?}");
    assert!(refused.stderr.contains("partition 3 "), "{refused:?}");
    let [first, second] = [(); 2].map(|()| {
        let run = workspace.run([&"backup", &"--disk", &number, &"--exclude", &"3"]);
        println!("{run:?}");
        run.succeeded()
    });

    for text in [&first.stdout, &first.stderr] {
        assert!(!text.contains("not read"), "{first:?}");
        assert!(!text.contains("skugga verify"), "{first:?}");
    }
    let count = second.field("reused chunks");
    assert_ne!(count, "0");
    let notice =
        format!("reused chunks were not read again: {count}; `skugga verify` checks them\n");
    assert!(second.stdout.ends_with(&notice), "{second:?}");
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
    let first = format!("disk {disk}: {} bytes, 512 bytes per sector", 2_u64 << 30);
    let mut lines = stdout.lines().skip_while(|line| *line != first).skip(1);
    assert!(lines.next().unwrap().starts_with("  model: "));
    assert!(lines.next().unwrap().starts_with("  serial number: "));
    let partitions: Vec<_> = lines.take_while(|line| line.starts_with("  ")).collect();
    let [reserved, ntfs, fat] = partitions[..] else {
        panic!("{partitions:?}");
    };
    assert!(reserved.starts_with("  partition 1: "), "{reserved}");
    assert!(reserved.contains(" bytes, no volume: "), "{reserved}");
    let expected = format!("  partition 2: {} bytes, NTFS, BitLocker off: ", 1 << 30);
    assert!(ntfs.starts_with(&expected), "{ntfs}");
    assert!(fat.starts_with("  partition 3: "), "{fat}");
    assert!(fat.contains(" bytes, FAT32, BitLocker off: "), "{fat}");
}
