//! A link with the name of a manifest, index file or pack is reported, not silently left out
//! (repository-maintenance FR-02, FR-03, FR-08).

#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::verify::{DamagedObject, VerifyOptions};
use imgtool_repo::{Error, Repository};
use tempfile::TempDir;

use common::fixture::{back_up, create, files, flip, names, noise_chunks};
use common::tombstoned::{TOMBSTONE, path, retire, write_tombstone};
use common::verified::{damage, verify, verify_with};

/// Moves the file aside and puts a link to it in its place.
fn link(root: &Path, name: ObjectName) {
    let file = path(root, name);
    let moved = root.join("moved");
    fs::rename(&file, &moved).unwrap();
    symlink(&moved, &file).unwrap();
}

/// Two backups, and a link in place of the manifest of the first.
fn linked_manifest() -> (TempDir, Repository, [ObjectId; 2]) {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let ids = [0..3, 3..6].map(|seeds| back_up(&repository, "", &noise_chunks(seeds)).unwrap());
    link(dir.path(), ObjectName::Manifest(ids[0]));
    (dir, repository, ids)
}

#[test]
fn list_reports_linked_manifest() {
    let (_dir, repository, [linked, other]) = linked_manifest();

    let list = repository.backups().unwrap();

    let valid: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
    assert_eq!(valid, [other]);
    let damaged: Vec<_> = list.damaged.iter().map(|it| it.file).collect();
    assert_eq!(damaged, [ObjectName::Manifest(linked)]);
}

#[test]
fn verify_reports_linked_manifest_as_damage_to_its_backup() {
    let (_dir, repository, [linked, other]) = linked_manifest();
    let found = DamagedObject::File(ObjectName::Manifest(linked));

    let report = verify(&repository);

    assert_eq!(damage(&report), [(found, vec![linked])]);
    assert_eq!(report.backups, 1);
    for chosen in [linked, other] {
        let options = VerifyOptions {
            backups: vec![chosen],
            quick: false,
        };
        let report = verify_with(&repository, &options);
        assert_eq!(damage(&report), [(found, vec![linked])]);
    }
}

#[test]
fn linked_manifest_is_found_by_its_start_but_not_forgotten() {
    let (dir, repository, [linked, other]) = linked_manifest();
    let prefix = &linked.to_string()[..8];
    assert_eq!(repository.backups_with_prefix(prefix).unwrap(), [linked]);
    let before = files(dir.path());

    for chosen in [&[linked][..], &[other, linked]] {
        let result = repository.forget(chosen);

        assert!(matches!(result, Err(Error::Storage { .. })), "{result:?}");
        assert!(files(dir.path()) == before);
    }
}

fn one_of(root: &Path, kind: ObjectKind) -> ObjectName {
    names(root, kind)[0]
}

#[test]
fn rebuild_reports_linked_pack_and_index() {
    for kind in [ObjectKind::Pack, ObjectKind::Index] {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        back_up(&repository, "", &noise_chunks(0..3)).unwrap();
        let linked = one_of(dir.path(), kind);
        link(dir.path(), linked);

        let report = repository.rebuild_index(&CancelToken::default()).unwrap();

        let packs = report.unreadable_packs.iter().map(|it| it.file);
        let indexes = report.unreadable_indexes.iter().map(|it| it.file);
        assert_eq!(
            packs.chain(indexes).collect::<Vec<_>>(),
            [linked],
            "{kind:?}"
        );
    }
}

#[test]
fn verify_reports_linked_index_and_retire_keeps_damaged_tombstone() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let index = one_of(dir.path(), ObjectKind::Index);
    link(dir.path(), index);
    write_tombstone(dir.path(), &repository, vec![ObjectId::from_bytes([1; 16])]);
    flip(dir.path(), TOMBSTONE, 70);

    let found = verify(&repository).findings;
    let report = retire(&repository).unwrap();

    let is_index = |object: DamagedObject| object == DamagedObject::File(index);
    assert!(found.iter().any(|it| is_index(it.object)), "{found:?}");
    assert!(report.deleted.is_empty(), "{:?}", report.deleted);
    assert!(path(dir.path(), TOMBSTONE).exists());
}
