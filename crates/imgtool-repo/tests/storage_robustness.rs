//! Damage and clutter in a repository that must not stop more than it has to.

mod common;

#[cfg(unix)]
use std::fs;

use imgtool_repo::Repository;
use imgtool_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};

use common::fault_storage::{FaultStorage, Op};
use common::fixture::{
    back_up, copies_of, create, damage_copy, map_ids, noise_chunks, read_chunks, write_file,
};
use common::pruned::{age_tombstones, prune};
use common::verified::open_logged;

/// Otherwise every later backup of the unchanged region fails once all of it was read.
#[test]
fn damaged_map_is_stored_again() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let first = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let map = map_ids(&repository, &first)[0];
    damage_copy(dir.path(), &copies_of(dir.path(), map)[0]);

    let second = back_up(&repository, "", &noise_chunks(0..3)).unwrap();

    assert!(read_chunks(&repository, &second).unwrap() == noise_chunks(0..3));
    assert!(read_chunks(&repository, &first).unwrap() == noise_chunks(0..3));
}

/// A leftover that somebody holds open must not stop every later backup and prune.
#[test]
fn leftover_that_cannot_be_removed_is_left() {
    let dir = tempfile::tempdir().unwrap();
    drop(create(dir.path(), 0));
    let [held, other] = [1, 2]
        .map(|byte| ObjectName::Tmp(imgtool_format::header::ObjectId::from_bytes([byte; 16])));
    write_file(dir.path(), held, b"held");
    write_file(dir.path(), other, b"other");
    let storage = FaultStorage::new(dir.path());
    storage.faults().fail_removal_of(held);
    let repository = Repository::open_in(Box::new(storage)).unwrap();

    back_up(&repository, "", &noise_chunks(0..1)).unwrap();
    prune(&repository).unwrap();

    let left = LocalStorage::new(dir.path()).list(ObjectKind::Tmp).unwrap();
    let left: Vec<_> = left.into_iter().map(|file| file.name).collect();
    assert_eq!(left, [held]);
}

/// Much time can pass before a tombstone is published, in which the storage may vanish.
#[test]
fn tombstones_are_published_only_into_the_repository_that_is_there() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let id = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    back_up(&repository, "", &noise_chunks(5..6)).unwrap();
    repository.forget(&[id]).unwrap();
    age_tombstones(dir.path());
    let (repository, faults) = open_logged(dir.path());

    prune(&repository).unwrap();

    let log = faults.log();
    let publish = log
        .iter()
        .position(|op| matches!(op, Op::Publish(_, ObjectName::Tombstone(_))))
        .unwrap();
    let confirm = log[..publish]
        .iter()
        .rposition(|op| matches!(op, Op::Confirm))
        .unwrap();
    let check = Op::OpenRead(ObjectName::Config);
    assert!(
        log[..confirm].ends_with(&[
            check.clone(),
            Op::Size(ObjectName::Config),
            Op::Read(ObjectName::Config)
        ]),
        "{log:?}"
    );
}

/// For example what a NAS keeps about its files.
#[cfg(unix)]
#[test]
fn other_directories_below_packs_are_ignored() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    let other = dir.path().join("packs/@eaDir");
    fs::create_dir(&other).unwrap();
    fs::set_permissions(&other, fs::Permissions::from_mode(0o000)).unwrap();

    let result = back_up(&repository, "", &noise_chunks(2..3));

    fs::set_permissions(&other, fs::Permissions::from_mode(0o700)).unwrap();
    result.unwrap();
}

#[cfg(unix)]
#[test]
fn storage_errors_name_the_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    drop(create(dir.path(), 0));
    let closed = dir.path().join("manifests");
    fs::create_dir_all(&closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();

    let listed = LocalStorage::new(dir.path()).list(ObjectKind::Manifest);
    let opened = LocalStorage::new(dir.path()).open_read(&ObjectName::Pack(
        imgtool_format::header::ObjectId::from_bytes([3; 16]),
    ));

    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    let listed = listed.unwrap_err().to_string();
    assert!(listed.contains("manifests"), "{listed}");
    let opened = opened.map(drop).unwrap_err();
    assert_eq!(opened.kind(), std::io::ErrorKind::NotFound);
    assert!(opened.to_string().contains(".pack"), "{opened}");
}
