//! The harness changes only disks that this test made and the write guard accepts (write-guard
//! FR-15, BR-06). Except for the first test, a fake stands for the computer.

#[path = "harness_changes/fake.rs"]
mod fake;
#[path = "common/ledger.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ledger;
#[path = "common/vhdx.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod vhdx;

use std::fs::{self, File};
use std::iter;
use std::path::Path;
use std::time::{Duration, SystemTime};

use fake::{Setup, State, list_of_disks, volume_of};
use vhdx::Harness;
use vhdx::disks::{Disk, Kind, selected_disk};
use vhdx::image::{AttachedDisk, Image};
use vhdx::programs::{Change, Letter, Request, Start, VolumeName, rest_of_pause};
use vhdx::queries::Query;

/// Every kind of change. A new one does not compile before it has a place here.
fn kinds(folder: &Path) -> impl Iterator<Item = Kind<'_>> {
    iter::successors(Some(Kind::Format), move |kind| match kind {
        Kind::Format => Some(Kind::Mount(folder)),
        Kind::Mount(_) => Some(Kind::AssignLetter),
        Kind::AssignLetter => Some(Kind::RemoveLetter),
        Kind::RemoveLetter => None,
    })
}

/// Write-guard AC-18, for the real computer and for the fake. `started` counts the programs.
fn check_only_own_disks_are_changed(harness: &Harness, started: &dyn Fn() -> usize) {
    let folder = tempfile::tempdir().unwrap();
    let assert_refused = |disk: &Disk, reason: &str| {
        let before = started();
        for kind in kinds(folder.path()) {
            let error = disk.change(kind).unwrap_err();
            println!("{kind:?}: {error}");
            assert!(error.contains(reason), "{kind:?}: {error}");
        }
        assert_eq!(started(), before, "a program was started");
    };

    let unlisted = harness.create_unlisted("unlisted").unwrap();
    unlisted.attach().unwrap();
    assert_refused(&Disk::of(&unlisted).unwrap(), "not in the ledger");
    drop(unlisted);

    let images = ["first", "second"].map(|name| harness.create(name).unwrap());
    let [first, second] = images.each_ref().map(|image| {
        image.attach().unwrap();
        let disk = Disk::of(image).unwrap();
        let before = started();
        disk.change(Kind::Format).unwrap();
        // Shows that the count would notice a program.
        assert!(started() > before);
        disk
    });
    first.change(Kind::AssignLetter).unwrap();
    first.lose_letter_to(&second).unwrap();
    assert_refused(&first, "leads to");

    images[1].detach().unwrap();
    assert_refused(&second, "one disk was expected");
}

/// With the real programs and the real guard.
#[cfg(windows)]
#[test]
fn harness_changes_only_its_own_disks() {
    let harness = Harness::start().unwrap();
    check_only_own_disks_are_changed(&harness, &vhdx::programs::started);
}

#[test]
fn harness_changes_only_its_own_disks_on_a_fake_computer() {
    let setup = Setup::new();
    let started = || setup.state.borrow().programs().count();
    check_only_own_disks_are_changed(&setup.harness, &started);
}

type Doubt = fn(&mut State);

/// What can be wrong with a disk that is formatted and has a letter, and what the error says.
const DOUBTS: [(&str, Doubt); 7] = [
    ("denied", |state| state.answers = vec![Err("denied".into())]),
    ("one disk was expected", |state| state.disks.clear()),
    ("is disk 0", |state| state.disks[0].1 = 0),
    ("is on [0]", |state| state.volumes[1].1 = vec![0]),
    ("is on [5, 0]", |state| state.volumes[1].1 = vec![5, 0]),
    ("no volume", |state| state.volumes.truncate(1)),
    ("leads to", |state| state.letters[1].1 = volume_of(0)),
];

#[test]
fn doubt_about_a_disk_starts_nothing() {
    for (reason, doubt) in DOUBTS {
        let setup = Setup::new();
        let folder = setup.folder();
        let image = setup.attached_image();
        let disk = Disk::of(&image).unwrap();
        disk.change(Kind::Format).unwrap();
        disk.change(Kind::AssignLetter).unwrap();
        for kind in kinds(&folder) {
            doubt(&mut setup.state.borrow_mut());
            setup.take_events();
            let error = disk.change(kind).unwrap_err();
            assert!(error.contains(reason), "{reason}, {kind:?}: {error}");
            let started = setup.state.borrow().programs().count();
            assert_eq!(started, 0, "{reason}, {kind:?}");
        }
    }
}

#[test]
fn guard_is_asked_right_before_each_change() {
    let setup = Setup::new();
    let folder = setup.folder();
    let image = setup.attached_image();
    let disk = Disk::of(&image).unwrap();
    for kind in kinds(&folder) {
        disk.change(kind).unwrap();
        let expected: &[&str] = match kind {
            Kind::Format => &["check 5", "selected", "check 5", "format", "volumes"],
            Kind::Mount(_) | Kind::AssignLetter => &["check 5", "check 5", "mount"],
            Kind::RemoveLetter => &["check 5", "check 5", "remove"],
        };
        assert_eq!(setup.take_events(), expected, "{kind:?}");
    }
    assert_eq!(disk.root().unwrap(), volume_of(5).root());
    let letters = &setup.state.borrow().letters;
    assert_eq!(letters[0].1, volume_of(0), "the letter of another volume");
    assert_eq!(letters[1..], [(folder, volume_of(5))]);
}

/// The guard accepts the disk at first, and refuses it right before the change.
#[test]
fn second_check_stops_the_change() {
    for index in 0..kinds(Path::new("")).count() {
        let setup = Setup::new();
        let folder = setup.folder();
        let image = setup.attached_image();
        let disk = Disk::of(&image).unwrap();
        let kind = kinds(&folder).nth(index).unwrap();
        for earlier in kinds(&folder).take(index) {
            disk.change(earlier).unwrap();
        }
        setup.state.borrow_mut().answers = vec![Err("no".to_owned()), Ok(())];
        setup.take_events();
        assert_eq!(disk.change(kind).unwrap_err(), "no", "{kind:?}");
        let mut events = setup.take_events();
        assert_eq!(events.pop().unwrap(), "check 5", "{kind:?}");
        events.retain(|event| event != "selected");
        assert_eq!(events, ["check 5"], "{kind:?}");
    }
}

#[test]
fn nothing_is_formatted_unless_diskpart_selected_the_checked_disk() {
    let cases: [&[u32]; 4] = [&[], &[0], &[1], &[0, 5]];
    for marked in cases {
        let setup = Setup::new();
        setup.state.borrow_mut().marked = Some(marked);
        let image = setup.attached_image();
        let disk = Disk::of(&image).unwrap();
        disk.change(Kind::Format).unwrap_err();
        assert_eq!(setup.take_events(), ["check 5", "selected"], "{marked:?}");
    }
}

#[test]
fn selected_disk_is_the_only_one_with_a_mark() {
    assert_eq!(selected_disk(&list_of_disks(&[5])), Ok(5));
    assert_eq!(selected_disk("* Datentr\u{e4}ger 12   Online"), Ok(12));
    let doubtful = ["", "*", "* Disk", "* Disk ###", "* Disk -1", "  Disk 1  *"];
    for output in doubtful {
        assert!(selected_disk(output).is_err(), "{output:?}");
    }
    for marked in [&[][..], &[0, 1]] {
        assert!(selected_disk(&list_of_disks(marked)).is_err());
    }
}

#[test]
fn letter_is_checked_before_a_test_uses_it() {
    let setup = Setup::new();
    let image = setup.attached_image();
    let disk = Disk::of(&image).unwrap();
    disk.change(Kind::Format).unwrap();
    assert!(disk.letter_root().unwrap_err().contains("no letter"));
    disk.change(Kind::AssignLetter).unwrap();
    let root = disk.letter_root().unwrap();
    let letters = setup.state.borrow().letters.clone();
    assert_eq!(letters[1], (root, volume_of(5)));
    setup.state.borrow_mut().letters[1].1 = volume_of(0);
    assert!(disk.letter_root().unwrap_err().contains("leads to"));
}

#[test]
fn image_is_made_inside_only_on_the_volume_of_the_outer_one() {
    let setup = Setup::new();
    let harness = &setup.harness;
    let outer = harness.create_large("outer").unwrap();
    outer.attach().unwrap();
    let other = setup.attached_image();
    let [outer_disk, other_disk] = [&outer, &other].map(|image| {
        let disk = Disk::of(image).unwrap();
        disk.change(Kind::Format).unwrap();
        disk
    });
    let folder = harness.folder_for_volume().unwrap();
    let refused = |reason| {
        let error = harness.create_inside("inner", &outer).err().unwrap();
        assert!(error.contains(reason), "{error}");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0, "{reason}");
    };
    refused("no volume");
    other_disk.change(Kind::Mount(&folder)).unwrap();
    refused("is on [6]");
    outer_disk.change(Kind::Mount(&folder)).unwrap();

    let inner = harness.create_inside("inner", &outer).unwrap();
    let path = inner.path().to_owned();
    assert_eq!(path.parent(), Some(&*folder));
    let entries = ledger::read(folder.parent().unwrap()).unwrap();
    assert_eq!(entries.last().unwrap().path, path);
    inner.attach().unwrap();
    let inner_disk = Disk::of(&inner).unwrap();
    setup.state.borrow_mut().marked = Some(&[5]);
    let error = inner_disk.change(Kind::Format).unwrap_err();
    assert!(error.contains("disk 5 is selected"), "{error}");
    setup.state.borrow_mut().marked = None;
    inner_disk.change(Kind::Format).unwrap();
    assert_eq!(inner_disk.root().unwrap(), volume_of(7).root());
    drop(inner);
    assert!(!path.exists());
}

#[test]
fn volume_is_mounted_only_to_an_empty_folder() {
    let setup = Setup::new();
    let image = setup.attached_image();
    let disk = Disk::of(&image).unwrap();
    disk.change(Kind::Format).unwrap();
    setup.take_events();
    let folder = setup.folder();
    fs::write(folder.join("file"), "").unwrap();
    let absent = folder.join("absent");
    for refused in [&folder, &folder.join("file"), &absent, Path::new("tests")] {
        disk.change(Kind::Mount(refused)).unwrap_err();
        assert_eq!(setup.take_events(), ["check 5"], "{}", refused.display());
    }
}

/// An object is the only part of a command that is not fixed.
#[test]
fn changes_name_disks_and_volumes_only_by_their_objects() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.vhdx");
    let image = Image::new(directory.path(), path.clone()).unwrap();
    let select = format!("select vdisk file=\"{}\"", path.display());
    let own = volume_of(5);
    let root = r"\\?\Volume{0a000000-0000-0000-0000-000000000005}\";
    let letter = Letter::all().next().unwrap();
    let mount_vol = |arguments: [&str; 2]| Start::MountVol(arguments.map(Into::into).into());

    let disk = AttachedDisk::new(&image, 5);
    let script = |lines: &[&str]| Start::Diskpart(lines.iter().map(|&it| it.to_owned()).collect());
    let selected = Request::Selected(disk).start();
    assert_eq!(selected, script(&[&select, "list disk"]));
    let format = [
        &*select,
        "create partition primary",
        "format fs=ntfs quick label=TEST",
    ];
    let cases = [
        (Change::Format(disk), script(&format)),
        (
            Change::Mount(&own, Path::new("/folder")),
            mount_vol(["/folder", root]),
        ),
        (Change::AssignLetter(&own, letter), mount_vol(["Z:", root])),
        (Change::RemoveLetter(letter), mount_vol(["Z:", "/D"])),
    ];
    for (change, expected) in cases {
        assert_eq!(change.start(), expected);
    }
}

/// The number of a disk is never what selects it, only what is expected.
#[test]
fn nested_image_is_formatted_only_through_its_file() {
    let directory = Path::new("/it's");
    let nested = Image::nested(directory, directory.join("a.vhdx")).unwrap();
    let disk = AttachedDisk::new(&nested, 5);
    let find = "$image = Get-DiskImage -ImagePath '/it''s/a.vhdx' -StorageType VHDX; \
                $disk = @(if ($image.Attached) { $image | Get-Disk }); ";
    let [selected, format] = [
        Request::Selected(disk).start(),
        Change::Format(disk).start(),
    ]
    .map(|start| match start {
        Start::PowerShell(script) => script.strip_prefix(find).unwrap().to_owned(),
        other => panic!("{other:?}"),
    });
    assert!(selected.starts_with("$disk | ForEach-Object { '* Disk {0}' -f $_.Number }"));
    let (condition, change) = format.split_once("; $disk[0] | ").unwrap();
    let refused = "if ($disk.Count -ne 1 -or $disk[0].Number -ne 5 \
                   -or $disk[0].BusType -ne 'File Backed Virtual') { throw ";
    assert!(condition.starts_with(refused), "{condition}");
    assert_eq!(
        change,
        "Initialize-Disk -PartitionStyle MBR -PassThru -Confirm:$false \
         | New-Partition -UseMaximumSize \
         | Format-Volume -FileSystem NTFS -NewFileSystemLabel TEST -Confirm:$false"
    );
    // They would have to be escaped.
    assert!(!selected.contains('"') && !format.contains('"'));
}

/// The time is kept in a file, because each test can be a process of its own.
#[test]
fn next_script_waits_only_for_the_rest_of_the_pause() {
    let directory = tempfile::tempdir().unwrap();
    let ended = directory.path().join("ended");
    assert_eq!(rest_of_pause(&ended), Duration::ZERO, "no script before");
    let file = File::create(&ended).unwrap();
    let whole = Duration::from_secs(15);
    let now = SystemTime::now();
    let rest = |time| {
        file.set_modified(time).unwrap();
        rest_of_pause(&ended)
    };
    let part = rest(now - Duration::from_secs(5));
    assert!(part <= Duration::from_secs(10), "{part:?}");
    assert!(part > Duration::from_secs(5), "{part:?}");
    assert_eq!(rest(now - whole), Duration::ZERO);
    // The clock was set back.
    assert_eq!(rest(now + Duration::from_secs(3600)), whole);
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

/// Write-guard BR-06. That no other file names one of these programs is part of the source search.
#[test]
fn programs_start_in_one_module_and_queries_are_fixed() {
    for source in [
        include_str!("common/disks.rs"),
        include_str!("common/vhdx.rs"),
        include_str!("common/nested.rs"),
        include_str!("common/image.rs"),
        include_str!("common/windows_disks.rs"),
        include_str!("common/queries.rs"),
    ] {
        assert!(!source.contains("Command"));
    }
    let reading = [
        "Get-Partition",
        "Get-CimInstance",
        "Where-Object",
        "ForEach-Object",
    ];
    for query in [Query::SystemDisks, Query::PageFileDisks, Query::Volumes] {
        let words = query
            .script()
            .split(|it: char| !it.is_alphanumeric() && it != '-');
        // Parameters start with the dash.
        let commands = words.filter(|word| word.trim_start_matches('-').contains('-'));
        for command in commands {
            assert!(reading.contains(&command), "{query:?}: {command}");
        }
    }
}
