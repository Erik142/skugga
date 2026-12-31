//! How images are named and made, and those that only the tests of the guard need.

use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::{fs, mem};

use skugga_guard::ledger::{Entry, FileIdentity, NAME};

use super::ledger::{Ledger, PLAIN};
use super::programs::{Image, Request};
use super::vhdx::LedgerAside;
use super::{Disks, LIMIT, harness, is_listed, ledger, links};

#[test]
fn scripts_name_a_disk_only_by_its_image() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.vhdx");
    let image = Image::new(directory.path(), path.clone()).unwrap();
    let other = directory.path().join("b.vhdx");
    let parent = Image::new(directory.path(), other.clone()).unwrap();
    let file = format!("vdisk file=\"{}\"", path.display());
    let select = format!("select {file}");
    let create = format!("create {file} maximum=64 type=expandable");
    let create_large = format!("create {file} maximum=256 type=expandable");
    let create_child = format!("create {file} parent=\"{}\"", other.display());
    let child = Request::CreateChild {
        child: &image,
        parent: &parent,
    };
    let cases = [
        (Request::Create(&image), vec![create]),
        (Request::CreateLarge(&image), vec![create_large]),
        (child, vec![create_child]),
        (
            Request::Attach(&image),
            vec![select.clone(), "attach vdisk".to_owned()],
        ),
        (
            Request::Detach(&image),
            vec![select, "detach vdisk".to_owned()],
        ),
        (Request::List, vec!["list vdisk".to_owned()]),
    ];
    for (request, expected) in cases {
        assert_eq!(request.script(), expected);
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
        // The fake refuses to attach it.
        let path = unlisted.path().to_owned();
        disks.borrow_mut().attached.push(path);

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
