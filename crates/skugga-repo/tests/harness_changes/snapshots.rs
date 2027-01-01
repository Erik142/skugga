//! What the harness does to a volume and its snapshots for the tests of a backup. A snapshot is
//! deleted only by the id that it was created with, and only if it is one of a volume of the test.

#[cfg(windows)]
use std::fs::{self, File};

use super::fake::{Setup, list_of_snapshots, snapshot_of, volume_of};
#[cfg(windows)]
use super::ntfs;
#[cfg(windows)]
use super::vhdx::Harness;
use super::vhdx::disks::{Disk, Kind};
use super::vhdx::names::SnapshotId;
use super::vhdx::programs::{Change, Start};
use super::vhdx::queries::{Query, none_is_no_error, snapshots_of, volume_of_snapshot};

/// With the real programs. The id is one that no snapshot has, so nothing is deleted.
#[cfg(windows)]
#[test]
fn harness_marks_dismounts_and_limits_its_volume() {
    let harness = Harness::start().unwrap();
    let image = harness.create_sized("limited", 1, 512).unwrap();
    image.attach().unwrap();
    let disk = Disk::of(&image).unwrap();
    disk.change(Kind::AddVolume(ntfs(None, 4096))).unwrap();
    let root = disk.root().unwrap();
    let name = root.to_str().unwrap().trim_end_matches('\\');
    let is_dirty = || skugga_os::is_volume_dirty(&File::open(name).unwrap()).unwrap();

    disk.change(Kind::LimitShadowStorage).unwrap();
    let error = disk.change(Kind::DeleteSnapshot(snapshot_of(5)));
    let error = error.unwrap_err();
    println!("{error}");
    assert!(error.contains("is not listed"), "{error}");

    fs::write(root.join("file"), "content").unwrap();
    disk.change(Kind::Dismount).unwrap();
    assert_eq!(fs::read(root.join("file")).unwrap(), b"content");

    assert!(!is_dirty());
    disk.change(Kind::SetDirty).unwrap();
    assert!(is_dirty());
}

#[test]
fn snapshot_is_deleted_only_if_it_is_of_the_disk() {
    let setup = Setup::new();
    let image = setup.attached_image();
    let disk = Disk::of(&image).unwrap();
    disk.change(Kind::Format).unwrap();
    setup.take_events();
    for (id, reason) in [(0, "not of this disk"), (7, "is not listed")] {
        let error = disk.change(Kind::DeleteSnapshot(snapshot_of(id)));
        let error = error.unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert_eq!(setup.take_events(), ["check 5", "snapshots"], "{reason}");
    }
    disk.change(Kind::DeleteSnapshot(snapshot_of(5))).unwrap();
    let left = &setup.state.borrow().snapshots;
    assert_eq!(left[..], [(snapshot_of(0), volume_of(0))]);
}

#[test]
fn commands_name_only_the_volume_or_the_snapshot() {
    let own = volume_of(5);
    let bytes = [
        0x33, 0x22, 0x11, 0x00, 0x55, 0x44, 0x77, 0x66, 0x88, 0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE,
        0xFF,
    ];
    let id = SnapshotId::from(bytes);
    assert_eq!(id.bytes(), bytes);
    assert_eq!(id.to_string(), "{00112233-4455-6677-8899-aabbccddeeff}");
    let volume = r"\\?\Volume{0a000000-0000-0000-0000-000000000005}";
    let words = |text: String| text.split(' ').map(Into::into).collect();
    let fs_util = |text| Start::FsUtil(words(text));
    let vss_admin = |text| Start::VssAdmin(words(text));
    let limit = format!(r"add shadowstorage /for={volume}\ /on={volume}\ /maxsize=320MB");
    let cases = [
        (
            Change::SetDirty(&own),
            fs_util(format!("dirty set {volume}")),
        ),
        (
            Change::Dismount(&own),
            fs_util(format!("volume dismount {volume}")),
        ),
        (Change::LimitShadowStorage(&own), vss_admin(limit)),
        (Change::DeleteSnapshot(id), Start::DeleteSnapshot(id)),
    ];
    for (change, expected) in cases {
        assert_eq!(change.start(), expected);
    }
}

/// `vssadmin` could delete the oldest snapshot, or all of a volume or of the computer, and VSS a
/// whole set. The source search shows that no other file deletes one.
#[test]
fn no_deletion_without_an_id_exists() {
    let shim = include_str!("../../../skugga-windows/shim/delete.cpp");
    let call = concat!("Delete", "Snapshots(");
    assert_eq!(shim.matches(call).count(), 1);
    assert_eq!(shim.matches("VSS_OBJECT_").count(), 1);
    assert_eq!(shim.matches("VSS_OBJECT_SNAPSHOT,").count(), 1);
    for source in [
        include_str!("../common/programs.rs"),
        include_str!("../common/disks.rs"),
        include_str!("../common/image.rs"),
        include_str!("../common/queries.rs"),
        include_str!("../common/vhdx.rs"),
    ] {
        let source = source.to_ascii_lowercase();
        for other in [
            "/all",
            "/oldest",
            "\"delete\"",
            "delete shadows",
            "/shadow=",
            "resize",
        ] {
            assert!(!source.contains(other), "{other}");
        }
    }
    let query = Query::Snapshots.script();
    assert_eq!(
        query,
        r"& $env:SystemRoot\System32\vssadmin.exe list shadows"
    );
}

#[test]
fn volume_of_a_snapshot_is_found_by_the_id_of_the_snapshot() {
    let all = [0, 5].map(|disk| (snapshot_of(disk), volume_of(disk.into())));
    let list = list_of_snapshots(&all);
    for (id, volume) in &all {
        assert_eq!(volume_of_snapshot(&list, *id).as_ref(), Ok(volume));
    }
    let own = snapshot_of(5);
    let line = format!("Shadow Copy ID: {own}");
    // That of a set, one that is not there, and lists that end early or say something else.
    let set = volume_of_snapshot(&list, snapshot_of(0xEE)).unwrap_err();
    assert!(set.contains("is not listed"), "{set}");
    for list in [
        String::new(),
        line.clone(),
        format!("{line}\r\nOriginal Volume: "),
        format!("{line}\r\nOriginal Volume: (T:)"),
        format!("{line}\r\nProvider: {}", volume_of(5).root().display()),
        format!("{line}\r\n\r\n{list}"),
    ] {
        volume_of_snapshot(&list, own).unwrap_err();
    }
}

#[test]
fn snapshots_of_a_volume_are_found_in_the_list_of_all() {
    let all = [(1, 5), (2, 0), (3, 5)].map(|(id, disk)| (snapshot_of(id), volume_of(disk)));
    let list = list_of_snapshots(&all);
    for (disk, expected) in [(5, &[1, 3][..]), (0, &[2]), (7, &[])] {
        let expected: Vec<_> = expected
            .iter()
            .map(|id| snapshot_of(*id).to_string())
            .collect();
        assert_eq!(snapshots_of(&list, &volume_of(disk)), Ok(expected));
    }
    assert_eq!(snapshots_of("", &volume_of(5)), Ok(Vec::new()));
    // One whose volume is not told could be of any.
    let cut = list.rsplit_once("Original Volume").unwrap().0;
    snapshots_of(cut, &volume_of(0)).unwrap_err();
}

/// A volume without a drive letter has its own name in the parentheses.
#[test]
fn snapshot_of_a_volume_without_a_letter_is_found() {
    let volume = volume_of(5);
    let name = volume.root().display().to_string();
    let list = format!(
        "Shadow Copy ID: {}\r\n Original Volume: ({name}){name}\r\n",
        snapshot_of(1)
    );
    let found = snapshots_of(&list, &volume);
    assert_eq!(found, Ok(vec![snapshot_of(1).to_string()]));
}

#[test]
fn list_without_snapshots_is_no_error() {
    let none = "exit code: 1: No items found that satisfy the query.".to_owned();
    assert_eq!(none_is_no_error(Err(none)), Ok(String::new()));
    let denied = Err("exit code: 2: Error: You don't have the correct permissions".to_owned());
    assert_eq!(none_is_no_error(denied.clone()), denied);
    let list = Ok("a list".to_owned());
    assert_eq!(none_is_no_error(list.clone()), list);
}
