//! How images are named and made, and those that only the tests of the guard need.

use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::{fs, mem};

use skugga_guard::ledger::{Entry, FileIdentity, NAME};

use super::ledger::{Ledger, PLAIN};
use super::vhdx::aside::LedgerAside;
use super::vhdx::image::{AttachedDisk, Image};
use super::vhdx::programs::{Change, Request, Start};
use super::vhdx::volumes::{FileSystem, NewVolume};
use super::{Disks, LIMIT, harness, is_listed, ledger, links};

#[test]
fn scripts_name_a_disk_only_by_its_image() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.vhdx");
    let image = Image::new(directory.path(), path.clone()).unwrap();
    let other = directory.path().join("b.vhdx");
    let parent = Image::new(directory.path(), other.clone()).unwrap();
    let file = format!("vdisk file=\"{}\"", path.display());
    let create = format!("create {file} maximum=64 type=expandable");
    let create_large = format!("create {file} maximum=1024 type=expandable");
    let create_child = format!("create {file} parent=\"{}\"", other.display());
    let child = Request::CreateChild {
        child: &image,
        parent: &parent,
    };
    let cases = [
        (Request::Create(&image), vec![create]),
        (Request::CreateLarge(&image), vec![create_large]),
        (child, vec![create_child]),
        (Request::List, vec!["list vdisk".to_owned()]),
    ];
    for (request, expected) in cases {
        assert_eq!(request.start(), Start::Diskpart(expected));
    }
}

/// The only request that is a call and not a program.
#[test]
fn image_of_another_size_is_made_under_its_own_path() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.vhdx");
    let image = Image::new(directory.path(), path.clone()).unwrap();
    let request = Request::CreateSized {
        image: &image,
        gib: 5,
        sector_size: 4096,
    };
    let expected = Start::NewImage {
        path,
        size: 5 << 30,
        sector_size: 4096,
    };
    assert_eq!(request.start(), expected);
}

/// `diskpart` takes an image on another one for detached.
#[test]
fn images_are_attached_and_detached_by_the_path_of_the_file() {
    let directory = Path::new("/it's");
    let image = Image::nested(directory, directory.join("a.vhdx")).unwrap();
    // The separator differs between systems.
    let path = directory.join("a.vhdx").display().to_string();
    let path = path.replace('\'', "''");
    let cases = [
        (Request::Attach(&image), "Mount", ""),
        (
            Request::AttachReadOnly(&image),
            "Mount",
            " -Access ReadOnly",
        ),
        (Request::Detach(&image), "Dismount", ""),
    ];
    for (request, verb, access) in cases {
        let script = format!("{verb}-DiskImage -ImagePath '{path}' -StorageType VHDX{access}");
        assert_eq!(request.start(), Start::PowerShell(script));
    }
    assert!(Image::nested(directory, PathBuf::from("/other/a.vhdx")).is_err());
}

#[test]
fn copy_is_attached_by_its_own_kind() {
    let directory = Path::new("/images");
    let path = directory.join("a.vhd");
    let image = Image::fixed(directory, path.clone()).unwrap();
    let path = path.display();
    for (request, verb) in [
        (Request::Attach(&image), "Mount"),
        (Request::Detach(&image), "Dismount"),
    ] {
        let script = format!("{verb}-DiskImage -ImagePath '{path}' -StorageType VHD");
        assert_eq!(request.start(), Start::PowerShell(script));
    }
    for refused in ["/images/a.vhdx", "/other/a.vhd", "/images/a\"b.vhd"] {
        assert!(
            Image::fixed(directory, refused.into()).is_err(),
            "{refused}"
        );
    }
}

/// The rest of a script that starts by finding the image.
fn after(script: &str, image: &str, find: &str) -> String {
    let (start, rest) = script.split_once(find).unwrap();
    assert!(start.starts_with(image), "{start}");
    rest.to_owned()
}

/// The number of a disk is never what selects it, only what is expected.
#[test]
fn nested_image_is_formatted_only_through_its_file() {
    let directory = Path::new("/it's");
    let nested = Image::nested(directory, directory.join("a.vhdx")).unwrap();
    let disk = AttachedDisk::new(&nested, 5);
    // Up to the separator, which differs between systems.
    let image = "$image = Get-DiskImage -ImagePath '/it''s";
    let find = "a.vhdx' -StorageType VHDX; $disk = @(if ($image.Attached) { $image | Get-Disk }); ";
    let [selected, format] = [
        Request::Selected(disk).start(),
        Change::Format(disk).start(),
    ]
    .map(|start| match start {
        Start::PowerShell(script) => after(&script, image, find),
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

/// What the script does with disk 5, after it has found and checked that as above.
fn added(image: &Image, new: NewVolume) -> String {
    let start = Change::AddVolume(AttachedDisk::new(image, 5), new).start();
    let Start::PowerShell(script) = start else {
        panic!("{start:?}");
    };
    assert!(!script.contains('"'), "{script}");
    let find = "a.vhdx' -StorageType VHDX; $disk = @(if ($image.Attached) { $image | Get-Disk }); ";
    let script = after(&script, "$image = Get-DiskImage -ImagePath '/it''s", find);
    let (condition, change) = script.split_once("; $target = $disk[0]; ").unwrap();
    let refused = "if ($disk.Count -ne 1 -or $disk[0].Number -ne 5 \
                   -or $disk[0].BusType -ne 'File Backed Virtual') { throw ";
    assert!(condition.starts_with(refused), "{condition}");
    change.to_owned()
}

/// Whether the image is nested or not.
#[test]
fn volume_is_added_only_through_the_file_of_its_image() {
    let directory = Path::new("/it's");
    let ntfs = |cluster_size| FileSystem::Ntfs { cluster_size };
    let small = "-FileSystem NTFS -AllocationUnitSize 512";
    let large = "-FileSystem NTFS -AllocationUnitSize 65536";
    let cases = [
        (None, Some(300), ntfs(512), "-Size 300MB", small),
        (None, None, ntfs(65536), "-UseMaximumSize", large),
        (
            Some(1043),
            Some(64),
            FileSystem::Fat32,
            "-Offset 1043MB -Size 64MB",
            "-FileSystem FAT32",
        ),
    ];
    for new_image in [Image::new, Image::nested] {
        let image = new_image(directory, directory.join("a.vhdx")).unwrap();
        for (start_mib, mib, file_system, place, arguments) in cases {
            let expected = format!(
                "if ($target.PartitionStyle -eq 'RAW') {{ $target = $target \
                 | Initialize-Disk -PartitionStyle GPT -PassThru -Confirm:$false }}; \
                 $target | New-Partition {place} \
                 | Format-Volume {arguments} -NewFileSystemLabel TEST -Confirm:$false"
            );
            let new = NewVolume {
                start_mib,
                mib,
                file_system,
            };
            assert_eq!(added(&image, new), expected);
        }
    }
}

#[test]
fn image_lies_directly_in_the_directory_of_the_harness() {
    let directory = Path::new("/images");
    let new = |path: &str| Image::new(directory, PathBuf::from(path));
    assert!(new("/images/a-1.vhdx").is_ok());
    let refused = [
        "a.vhdx",
        "/a.vhdx",
        "/other/a.vhdx",
        "/images/below/a.vhdx",
        "/images/../a.vhdx",
        "/images/.vhdx",
        "/images/a.vhd",
        "/images/a.vhdx:stream",
        "/images/a\"b.vhdx",
        "/images/a\nselect disk 0.vhdx",
        "/images/\u{e5}.vhdx",
    ];
    for path in refused {
        assert!(new(path).is_err(), "{path:?}");
    }
    let quoted = Path::new("/ima\"ges");
    assert!(Image::new(quoted, quoted.join("a.vhdx")).is_err());
}

/// The images of write-guard AC-07, AC-09 and AC-10.
#[test]
fn failure_removes_the_images_for_tests_of_the_guard() {
    let directory = tempfile::tempdir().unwrap();
    let disks = Rc::<RefCell<Disks>>::default();
    let harness = harness(directory.path(), &disks).unwrap();
    let failure = panic::catch_unwind(AssertUnwindSafe(|| {
        let unlisted = harness.create_unlisted("unlisted").unwrap();
        assert!(!is_listed(unlisted.path()));
        disks.borrow_mut().accepts_unlisted = true;
        unlisted.attach().unwrap();
        disks.borrow_mut().accepts_unlisted = false;

        let replaced = harness.create("replaced").unwrap();
        replaced.attach().unwrap();
        fs::write(replaced.path(), "old content").unwrap();
        let listed = ledger::read(directory.path()).unwrap();
        replaced.replace().unwrap();
        assert_eq!(disks.borrow().detached, [replaced.path()]);
        assert_eq!(fs::read(replaced.path()).unwrap(), b"image");
        assert_eq!(ledger::read(directory.path()).unwrap(), listed);
        replaced.attach().unwrap();

        let parent = harness.create("parent").unwrap();
        let child = harness.create_child("child", &parent).unwrap();
        assert!(is_listed(parent.path()) && is_listed(child.path()));
        child.attach().unwrap();
        panic!("the failure of a test");
    }));
    let failure = failure.unwrap_err();
    assert_eq!(failure.downcast_ref(), Some(&"the failure of a test"));
    assert_eq!(disks.borrow().attached, <[PathBuf; 0]>::default());
    assert_eq!(ledger::read(directory.path()).unwrap(), []);
    let files = fs::read_dir(directory.path()).unwrap();
    let names = files.map(|file| file.unwrap().file_name());
    let images: Vec<_> = names
        .filter(|name| name.to_str().unwrap().contains(".vhdx"))
        .collect();
    assert!(images.is_empty(), "{images:?}");
}

/// Windows deletes no file that the disk of an attached child needs.
#[test]
fn next_start_removes_a_child_before_its_parent() {
    let directory = tempfile::tempdir().unwrap();
    let disks = Rc::<RefCell<Disks>>::default();
    let killed = harness(directory.path(), &disks).unwrap();
    let parent = killed.create("parent").unwrap();
    let child = killed.create_child("child", &parent).unwrap();
    parent.attach().unwrap();
    child.attach().unwrap();
    let paths = [child.path().to_owned(), parent.path().to_owned()];
    mem::forget(child);
    mem::forget(parent);
    drop(killed);

    drop(harness(directory.path(), &disks).unwrap());
    assert_eq!(disks.borrow().detached, paths);
    assert!(!paths[0].exists() && !paths[1].exists());
    assert_eq!(ledger::read(directory.path()).unwrap(), []);
}

/// The volume with the inner image is gone once the outer one is detached.
#[test]
fn next_start_removes_an_inner_image_before_the_outer_one() {
    let directory = tempfile::tempdir().unwrap();
    let disks = Rc::<RefCell<Disks>>::default();
    let killed = harness(directory.path(), &disks).unwrap();
    let folder = killed.folder_for_volume().unwrap();
    drop(killed);
    let paths = [directory.path().join("outer.vhdx"), folder.join("a.vhdx")];
    let mut ledger = Ledger::open(directory.path(), PLAIN, LIMIT).unwrap();
    for path in paths.clone() {
        fs::write(&path, "image").unwrap();
        let identity = FileIdentity::of(&path).unwrap().unwrap();
        disks.borrow_mut().attached.push(path.clone());
        ledger.add(Entry { path, identity }).unwrap();
    }
    drop(ledger);

    let harness = harness(directory.path(), &disks).unwrap();
    let [outer, inner] = paths;
    assert!(!outer.exists() && !inner.exists());
    assert_eq!(disks.borrow().detached, [inner, outer]);
    assert_eq!(ledger::read(directory.path()).unwrap(), []);
    // The folder that is left is no obstacle, but one with a file in it is.
    fs::write(harness.folder_for_volume().unwrap().join("a"), "").unwrap();
    harness.folder_for_volume().unwrap_err();
}

#[test]
fn ledger_that_was_set_aside_comes_back_after_a_failure() {
    let directory = tempfile::tempdir().unwrap();
    let harness = harness(directory.path(), &Rc::default()).unwrap();
    let vhdx = harness.create("image").unwrap();
    let listed = ledger::read(directory.path()).unwrap();
    let read = || ledger::read(directory.path()).unwrap();
    let place = directory.path().join(NAME);
    let leave_nothing = |_: &LedgerAside| {};
    let leave_a_file = |aside: &LedgerAside| {
        aside.put(b"first").unwrap();
        aside.put(b"second").unwrap();
        assert_eq!(fs::read(&place).unwrap(), b"second");
        aside.put(&fs::read(aside.real()).unwrap()).unwrap();
        assert_eq!(read(), listed);
    };
    let leave_a_link = |aside: &LedgerAside| {
        aside.clear().unwrap();
        links::symlink(aside.real(), aside.place());
    };
    let cases: [&dyn Fn(&LedgerAside); 3] = [&leave_nothing, &leave_a_file, &leave_a_link];
    for case in cases {
        let failure = panic::catch_unwind(AssertUnwindSafe(|| {
            let aside = harness.set_ledger_aside().unwrap();
            assert!(!place.exists());
            case(&aside);
            panic!("the failure of a test");
        }));
        let failure = failure.unwrap_err();
        assert_eq!(failure.downcast_ref(), Some(&"the failure of a test"));
        assert!(fs::symlink_metadata(&place).unwrap().is_file());
        assert_eq!(read(), listed);
    }
    drop(vhdx);
    assert_eq!(read(), []);
}
