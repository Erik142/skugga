//! `restore --disk` on a real disk. That is an image of the harness, which refuses every computer
//! other than a hosted runner.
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

use support::{Run, Workspace};
use vhdx::disks::{Disk, Kind};
use vhdx::volumes::{FileSystem, NewVolume};
use vhdx::{Harness, Vhdx};

const GIB: u32 = 2;

/// Windows also makes a reserved partition, which a backup records without content.
fn add_volume(vhdx: &Vhdx) {
    let disk = Disk::of(vhdx).unwrap();
    let new = NewVolume {
        start_mib: None,
        mib: Some(1 << 10),
        file_system: FileSystem::Ntfs { cluster_size: 4096 },
    };
    disk.change(Kind::AddVolume(new)).unwrap();
    fs::write(disk.root().unwrap().join("file"), [7; 100_000]).unwrap();
}

/// What `disks` prints about one disk.
fn listed(disk: u32) -> Vec<String> {
    let program = env!("CARGO_BIN_EXE_skugga");
    let output = Command::new(program).arg("disks").output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let start = format!("disk {disk}: ");
    let mut lines = stdout.lines().skip_while(|line| !line.starts_with(&start));
    let first = lines.next().unwrap_or_else(|| panic!("{stdout}"));
    let details = lines.take_while(|line| line.starts_with("  "));
    let lines = [first].into_iter().chain(details);
    lines.map(str::to_owned).collect()
}

/// The description of the same disk before a restore, which does not ask about volumes.
fn expected_notice(listed: &[String], disk: u32) -> String {
    let [_, model, serial_number, reserved, volume] = listed else {
        panic!("{listed:?}");
    };
    let size = u64::from(GIB) << 30;
    let [reserved, volume] = [reserved, volume].map(|line| {
        let (size, rest) = line.split_once(" bytes, ").unwrap();
        // No file system and no state of BitLocker has a colon in its name.
        let (_, name) = rest.split_once(": ").unwrap();
        format!("{size} bytes: {name}")
    });
    format!(
        "to be overwritten: disk {disk}, {size} bytes, 512 bytes per sector\n\
         {model}\n\
         {serial_number}\n\
         \x20 found: a GPT with 2 partitions\n\
         {reserved}\n\
         {volume}\n\
         \x20 disk GUID: the one that the backup records\n"
    )
}

/// Each statement of BR-03 that applies. Nothing here is protected by BitLocker.
fn expect_closing_message(run: &Run, disk: u32) {
    for statement in [
        format!("disk {disk} is offline"),
        "Disk Management".to_owned(),
        "disconnect one of the two disks".to_owned(),
        "partitions without content, can still hold old data".to_owned(),
        "partition 1 was recorded without content: ".to_owned(),
    ] {
        assert!(run.stdout.contains(&statement), "{statement}: {run:?}");
    }
    assert!(!run.stdout.contains("BitLocker"), "{run:?}");
}

/// Disk-restore AC-18.
#[test]
fn cli_names_the_target_and_what_to_do() {
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("cli-restore", GIB, 512).unwrap();
    vhdx.attach().unwrap();
    add_volume(&vhdx);
    let disk = vhdx.disk_number().unwrap();
    let number = disk.to_string();
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let backup = workspace.run([&"backup", &"--disk", &number]).succeeded();
    let id = backup.field("backup");
    let before = listed(disk);

    let refused = workspace.run([&"restore", &id, &"--disk", &number]);
    println!("{}", refused.stderr);
    assert_eq!(refused.code, Some(2), "{refused:?}");
    assert!(refused.stderr.contains(" has a GPT with 2 partitions; "));
    assert_eq!(listed(disk), before);

    let run = workspace.run([
        &"restore",
        &id,
        &"--disk",
        &number,
        &"--overwrite",
        &"--read-back",
    ]);
    println!("{}{}", run.stderr, run.stdout);
    let run = run.succeeded();

    // Nothing comes before it, so neither does the first line of writing.
    let notice = expected_notice(&before, disk);
    assert!(run.stderr.starts_with(&notice), "{notice}{run:?}");
    assert!(run.stderr.contains("progress: writing "), "{run:?}");
    assert_eq!(run.field("restored"), id);
    assert_eq!(run.field("read back"), "yes");
    expect_closing_message(&run, disk);
    assert!(listed(disk)[0].ends_with(", offline"));
}
