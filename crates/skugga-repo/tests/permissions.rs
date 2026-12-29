//! Who may access the files of a repository. A backup holds everything that was on the disk.
// Modes, the umask and inherited entries of macOS do not exist on Windows.
#![cfg(unix)]

mod common;

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use skugga_repo::{CreateOptions, Repository};

use common::fixture::{CHUNK_SIZE, back_up, noise_chunks};

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Checks everything below `root`. Returns the number of files.
fn assert_modes(root: &Path, directories: u32, files: u32) -> usize {
    let mut count = 0;
    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        let expected = if path.is_dir() {
            count += assert_modes(&path, directories, files);
            directories
        } else {
            count += 1;
            files
        };
        assert_eq!(mode(&path), expected, "{}", path.display());
    }
    count
}

/// Creates a repository and makes a backup as another process would, so that every kind of file
/// exists: configuration, locks, pack, index and manifest.
fn create_and_back_up(root: &Path, options: CreateOptions) {
    let options = CreateOptions {
        chunk_size: CHUNK_SIZE,
        ..options
    };
    Repository::create(root, &options).unwrap();
    let repository = Repository::open(root).unwrap();
    back_up(&repository, "", &noise_chunks(0..2)).unwrap();
}

#[test]
fn only_the_owner_has_access_by_default() {
    let parent = tempfile::tempdir().unwrap();
    let absent = parent.path().join("absent");
    let existing = parent.path().join("existing");
    fs::create_dir(&existing).unwrap();
    fs::set_permissions(&existing, Permissions::from_mode(0o755)).unwrap();

    for root in [&absent, &existing] {
        create_and_back_up(root, CreateOptions::default());
        assert_eq!(assert_modes(root, 0o700, 0o600), 6);
    }

    assert_eq!(mode(&absent), 0o700);
    // The directory belongs to the user, who may have other plans for it.
    assert_eq!(mode(&existing), 0o755);
}

#[test]
fn the_umask_decides_if_requested() {
    let parent = tempfile::tempdir().unwrap();
    let (directory, file) = (parent.path().join("directory"), parent.path().join("file"));
    fs::create_dir(&directory).unwrap();
    fs::write(&file, b"").unwrap();
    let root = parent.path().join("repository");

    let options = CreateOptions {
        owner_only: false,
        ..CreateOptions::default()
    };
    create_and_back_up(&root, options);

    assert_modes(&root, mode(&directory), mode(&file));
    assert_eq!(mode(&root), mode(&directory));
}

/// Mode 0600 does not keep others out if the parent directory hands down an entry that lets them
/// in (RESTORE-2).
#[cfg(target_os = "macos")]
#[test]
fn inherited_access_control_entries_are_removed() {
    let parent = tempfile::tempdir().unwrap();
    let entry = "everyone allow read,file_inherit,directory_inherit";
    let chmod = std::process::Command::new("/bin/chmod")
        .args(["+a", entry])
        .arg(parent.path())
        .status();
    assert!(chmod.unwrap().success());
    let root = parent.path().join("repository");

    create_and_back_up(&root, CreateOptions::default());

    let listing = std::process::Command::new("/bin/ls")
        .args(["-leR"])
        .arg(parent.path())
        .output()
        .unwrap();
    let listing = String::from_utf8(listing.stdout).unwrap();
    assert!(!listing.contains("everyone"), "{listing}");
}
