//! What the harness checks before it uses its folders and its lock.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use super::ledger::{Making, PLAIN};
use super::vhdx::Harness;
use super::{NoPrograms, harness, is_listed, leave_an_image, links};

#[test]
fn folder_that_others_can_change_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let image = leave_an_image(harness(directory.path(), &Rc::default()).unwrap());
    let making = Making {
        is_protected: |_| Ok(false),
        ..PLAIN
    };
    let harness = Harness::new(directory.path(), making, Box::new(NoPrograms));
    let error = harness.err().unwrap();
    assert!(error.contains("others can change"), "{error}");
    assert!(image.exists() && is_listed(&image));
}

thread_local! {
    /// What the next checks of a folder find, from the last one on. If none is left, it is safe.
    static CHECKS: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
}

const CHECKED: Making = Making {
    is_protected: |_| Ok(CHECKS.with_borrow_mut(Vec::pop).unwrap_or(true)),
    ..PLAIN
};

/// Nothing is made in a folder that others can change, or behind a link.
#[test]
fn folders_are_checked_before_anything_is_made_in_them() {
    let directory = tempfile::tempdir().unwrap();
    let images = directory.path().join("images");
    let making = Making {
        is_protected: |_| Ok(false),
        ..PLAIN
    };
    Harness::new(&images, making, Box::new(NoPrograms))
        .err()
        .unwrap();
    assert!(!images.exists());
    let making = Making {
        is_protected: |path| Ok(!path.ends_with("images")),
        ..PLAIN
    };
    Harness::new(&images, making, Box::new(NoPrograms))
        .err()
        .unwrap();
    assert_eq!(fs::read_dir(&images).unwrap().count(), 0);
}

/// Another test may change the rights for a moment while it has the ledger.
#[test]
fn folders_are_checked_again_once_the_ledger_is_free() {
    let directory = tempfile::tempdir().unwrap();
    let start = |mut checks: Vec<bool>| {
        checks.reverse();
        CHECKS.set(checks);
        Harness::new(directory.path(), CHECKED, Box::new(NoPrograms)).map(drop)
    };
    start(vec![false, true, false, true, true, true]).unwrap();
    for later in [vec![false], vec![true, false]] {
        let error = start([vec![true, true], later].concat()).unwrap_err();
        assert!(error.contains("others can change"), "{error}");
    }
}

#[test]
fn lock_behind_a_link_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let images = directory.path().join("images");
    fs::create_dir(&images).unwrap();
    let elsewhere = directory.path().join("elsewhere");
    links::symlink(&elsewhere, &images.join("lock"));
    for exists in [false, true] {
        if exists {
            fs::write(&elsewhere, "").unwrap();
        }
        let harness = Harness::new(&images, PLAIN, Box::new(NoPrograms));
        assert!(harness.is_err(), "{exists}");
        assert_eq!(elsewhere.exists(), exists);
    }
}
