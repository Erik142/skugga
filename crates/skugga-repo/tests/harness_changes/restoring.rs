//! What the tests of a restore to a disk need: the disk goes offline and online, a volume is
//! checked without repair, and Windows is asked about the disks and their partitions.

#[cfg(windows)]
use std::fs;

use super::fake::{Setup, volume_of};
#[cfg(windows)]
use super::ntfs;
#[cfg(windows)]
use super::vhdx::Harness;
use super::vhdx::disks::{Disk, Kind};
use super::vhdx::image::{AttachedDisk, Image};
use super::vhdx::names::VolumeName;
use super::vhdx::programs::{Change, Start};
#[cfg(windows)]
use super::vhdx::queries::Query;
use super::vhdx::queries::{Partition, is_offline, partitions_of};

/// With the real programs.
#[cfg(windows)]
#[test]
fn harness_switches_and_checks_its_disk() {
    let harness = Harness::start().unwrap();
    let image = harness.create_sized("switched", 1, 512).unwrap();
    image.attach().unwrap();
    let disk = Disk::of(&image).unwrap();
    disk.change(Kind::AddVolume(ntfs(Some(300), 4096))).unwrap();
    let root = disk.root().unwrap();
    let volume = VolumeName::parse(root.to_str().unwrap()).unwrap();
    fs::write(root.join("file"), "content").unwrap();
    disk.change(Kind::CheckVolume(&volume)).unwrap();

    let number = image.disk_number().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let ask = |query: Query| {
        let log = directory.path().join("query.log");
        query.run(&log, |name| std::env::var(name).ok()).unwrap()
    };
    let partition = || {
        let found = partitions_of(&ask(Query::Partitions), number).unwrap();
        println!("{found:?}");
        let own = found.into_iter().find(|it| it.size == 300 << 20);
        own.expect("the partition is not listed")
    };
    assert_eq!(partition().file_system.as_deref(), Some("NTFS"));
    assert_eq!(partition().volume.as_ref(), Some(&volume));

    disk.change(Kind::Offline).unwrap();
    assert_eq!(is_offline(&ask(Query::Disks), number), Ok(true));
    let away = partitions_of(&ask(Query::Partitions), number).unwrap();
    assert!(away.iter().all(|it| it.file_system.is_none()), "{away:?}");

    disk.change(Kind::Online).unwrap();
    assert_eq!(is_offline(&ask(Query::Disks), number), Ok(false));
    assert_eq!(disk.find_root().unwrap(), root);
    assert_eq!(fs::read(root.join("file")).unwrap(), b"content");
}

#[test]
fn volume_is_checked_only_if_it_is_on_the_disk() {
    let setup = Setup::new();
    let image = setup.attached_image();
    let disk = Disk::of(&image).unwrap();
    disk.change(Kind::Format).unwrap();
    setup.take_events();
    let error = disk.change(Kind::CheckVolume(&volume_of(0))).unwrap_err();
    assert!(error.contains("is on [0]"), "{error}");
    assert_eq!(setup.take_events(), ["check 5"]);
}

/// As after a restore, whose disk has volumes that no test has made.
#[test]
fn volume_of_a_disk_that_the_test_did_not_make_is_checked() {
    let setup = Setup::new();
    let image = setup.attached_image();
    let disk = Disk::of(&image).unwrap();
    let found = (volume_of(5), vec![5]);
    setup.state.borrow_mut().volumes.push(found);
    disk.change(Kind::CheckVolume(&volume_of(5))).unwrap();
    assert_eq!(setup.take_events(), ["check 5", "check 5", "chk"]);
}

/// Windows has no volume of a disk that is offline.
#[test]
fn disk_that_was_taken_away_can_return() {
    let setup = Setup::new();
    let image = setup.attached_image();
    let disk = Disk::of(&image).unwrap();
    disk.change(Kind::Format).unwrap();
    disk.change(Kind::AssignLetter).unwrap();
    disk.change(Kind::Offline).unwrap();
    setup.state.borrow_mut().volumes.truncate(1);
    assert!(disk.root().is_err() && disk.letter_root().is_err());
    setup.take_events();
    disk.change(Kind::Online).unwrap();
    assert_eq!(setup.take_events(), ["check 5", "check 5", "online"]);
}

/// The number of the disk is only what is expected, and nothing asks for a repair.
#[test]
fn restore_changes_name_only_their_objects() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.vhdx");
    let image = Image::new(directory.path(), path.clone()).unwrap();
    let disk = AttachedDisk::new(&image, 5);
    for (change, expected) in [
        (Change::SetOffline(disk, true), "-IsOffline $true"),
        (Change::SetOffline(disk, false), "-IsOffline $false"),
        (Change::SetReadOnly(disk), "-IsReadOnly $true"),
    ] {
        let Start::PowerShell(script) = change.start() else {
            panic!("no script");
        };
        assert!(script.contains(&path.display().to_string()), "{script}");
        let refused = "if ($disk.Count -ne 1 -or $disk[0].Number -ne 5 \
                       -or $disk[0].BusType -ne 'File Backed Virtual') { throw ";
        assert!(script.contains(refused), "{script}");
        let end = format!("; $disk[0] | Set-Disk {expected}");
        assert!(script.ends_with(&end), "{script}");
        assert!(!script.contains('"'), "{script}");
    }
    let own = volume_of(5);
    let expected = Start::ChkDsk(vec![own.device().into()]);
    assert_eq!(Change::CheckVolume(&own).start(), expected);
}

#[test]
fn offline_state_is_that_of_the_disk_that_was_asked_for() {
    let list = "0 False\r\n5 True\r\n15 False\r\n";
    assert_eq!(is_offline(list, 0), Ok(false));
    assert_eq!(is_offline(list, 5), Ok(true));
    for (list, disk) in [(list, 1), ("", 0), ("5", 5), ("5 Yes", 5), ("x True", 5)] {
        assert!(is_offline(list, disk).is_err(), "{list:?}");
    }
}

#[test]
fn partitions_of_a_disk_have_their_file_systems() {
    let volume = volume_of(5);
    let path = volume.root().display().to_string();
    let list =
        format!("0|1048576|2048|NTFS|\r\n5|1048576|4096||\r\n5|2097152|8192|NTFS|{path}\r\n");
    let partition = |offset, size, file_system: Option<&str>, volume| Partition {
        offset,
        size,
        file_system: file_system.map(str::to_owned),
        volume,
    };
    let expected = vec![
        partition(1_048_576, 4096, None, None),
        partition(2_097_152, 8192, Some("NTFS"), Some(volume)),
    ];
    assert_eq!(partitions_of(&list, 5), Ok(expected));
    assert_eq!(partitions_of(&list, 7), Ok(Vec::new()));
    // A line that is not understood could be a partition of the disk.
    for line in [
        "5|1|2|",
        "x|1|2||",
        "5|-1|2||",
        "5|1|x||",
        "5|1|2||C:",
        "5|1|2|||",
    ] {
        assert!(partitions_of(line, 5).is_err(), "{line:?}");
    }
}

#[test]
fn volume_name_is_a_guid_and_nothing_more() {
    let accepted = [
        r"\\?\Volume{0a000000-0000-0000-0000-000000000005}",
        r"\\?\Volume{0a000000-0000-0000-0000-000000000005}\",
        r"\\?\Volume{0A000000-0000-0000-0000-000000000005}\",
    ];
    for name in accepted {
        assert_eq!(VolumeName::parse(name), Some(volume_of(5)), "{name:?}");
    }
    let refused = [
        "",
        "C:",
        r"\\?\Volume{}",
        r"\\?\Volume{0a000000-0000-0000-0000-00000000000}",
        r"\\?\Volume{0a000000-0000-0000-0000-00000000000g}",
        r"\\?\Volume{0a000000-0000-0000-0000-00000000000b}\folder",
        r"\\?\Volume{0a000000-0000-0000-0000-00000000000b} /D",
    ];
    for name in refused {
        assert_eq!(VolumeName::parse(name), None, "{name:?}");
    }
}
