//! Prune stops if it cannot know what the backups need (repository-maintenance FR-15).

mod common;

use std::fs;
use std::path::Path;

use imgtool_format::blob::BlobId;
use imgtool_format::header::ObjectId;
use imgtool_repo::error::{MissingObject, Remedy, StorageOp};
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::{Error, Repository};

use common::fault_storage::Faults;
use common::fixture::{
    CHUNK_SIZE, back_up, create, files, flip, forge_backup, map_ids, names, noise_chunks,
    raise_version, write_file,
};
use common::pruned::{age_tombstones, copy_repository, packs_of_chunk, prune};
use common::tombstoned::{damage, pack_of, path, write_tombstone};
use common::verified::open_logged;

/// A repository with one blob in each pack, whose first backup was forgotten.
struct Setup<'a> {
    root: &'a Path,
    /// Stored the chunks 3 to 5.
    backup: ObjectId,
    map: BlobId,
    /// Lists what the backup stored.
    index: ObjectName,
    faults: Faults,
}

impl<'a> Setup<'a> {
    fn new(root: &'a Path) -> (Self, Repository) {
        let repository = create(root, 0);
        let first = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
        back_up(&repository, "", &noise_chunks(1..3)).unwrap();
        let known = names(root, ObjectKind::Index);
        let backup = back_up(&repository, "", &noise_chunks(3..6)).unwrap();
        let mut index = names(root, ObjectKind::Index);
        index.retain(|name| !known.contains(name));
        let map = map_ids(&repository, &backup)[0];
        repository.forget(&[first]).unwrap();
        write_tombstone(root, &repository, packs_of_chunk(root, 0));
        age_tombstones(root);
        let leftover = ObjectName::Tmp(ObjectId::from_bytes([1; 16]));
        write_file(root, leftover, b"left");
        let (repository, faults) = open_logged(root);
        let index = index[0];
        let setup = Self {
            root,
            backup,
            map,
            index,
            faults,
        };
        (setup, repository)
    }

    fn pack(&self, seed: u64) -> ObjectName {
        ObjectName::Pack(packs_of_chunk(self.root, seed)[0])
    }
}

/// Makes one object unusable. Returns it and whether the backup is named.
type Break = fn(&Setup<'_>) -> (MissingObject, bool);
type IsExpected = fn(&Error) -> bool;

const IS_CORRUPT: IsExpected = |error| matches!(error, Error::Corrupt { .. });
const IS_MISSING: IsExpected = |error| matches!(error, Error::Missing { .. });
const IS_UNREADABLE: IsExpected = |error| {
    let expected = StorageOp::Read;
    matches!(error, Error::Storage { op, .. } if *op == expected)
};
const IS_UNSUPPORTED: IsExpected = |error| matches!(error, Error::Unsupported { .. });

const CASES: [(&str, Break, IsExpected, Remedy); 9] = [
    (
        "damaged manifest",
        |setup| {
            let name = ObjectName::Manifest(setup.backup);
            flip(setup.root, name, 100);
            (MissingObject::File(name), true)
        },
        IS_CORRUPT,
        Remedy::ForgetBackup,
    ),
    (
        "unreadable manifest",
        |setup| {
            let name = ObjectName::Manifest(setup.backup);
            setup.faults.fail_reads_of(name);
            (MissingObject::File(name), true)
        },
        IS_UNREADABLE,
        Remedy::RestoreAccess,
    ),
    (
        "manifest of a newer version",
        |setup| {
            let name = ObjectName::Manifest(setup.backup);
            raise_version(&path(setup.root, name), 8);
            (MissingObject::File(name), true)
        },
        IS_UNSUPPORTED,
        Remedy::UseNewerVersion,
    ),
    (
        "damaged map",
        |setup| {
            let pack = ObjectName::Pack(pack_of(setup.root, setup.map));
            damage(setup.root, setup.map);
            (MissingObject::File(pack), true)
        },
        IS_CORRUPT,
        Remedy::ForgetBackup,
    ),
    (
        "damaged index",
        |setup| {
            flip(setup.root, setup.index, 100);
            (MissingObject::File(setup.index), false)
        },
        IS_CORRUPT,
        Remedy::RebuildIndex,
    ),
    (
        "unreadable index",
        |setup| {
            setup.faults.fail_reads_of(setup.index);
            (MissingObject::File(setup.index), false)
        },
        IS_UNREADABLE,
        Remedy::RestoreAccess,
    ),
    (
        "unindexed live blob",
        |setup| {
            fs::remove_file(path(setup.root, setup.index)).unwrap();
            (MissingObject::Blob(setup.map), true)
        },
        IS_MISSING,
        Remedy::RebuildIndex,
    ),
    (
        "live blob only in a missing pack",
        |setup| {
            let pack = setup.pack(4);
            fs::remove_file(path(setup.root, pack)).unwrap();
            (MissingObject::File(pack), true)
        },
        IS_MISSING,
        Remedy::ForgetBackup,
    ),
    (
        "live blob only in a truncated pack",
        |setup| {
            let pack = setup.pack(4);
            let file = fs::read(path(setup.root, pack)).unwrap();
            write_file(setup.root, pack, &file[..file.len() - 1]);
            (MissingObject::File(pack), true)
        },
        IS_CORRUPT,
        Remedy::ForgetBackup,
    ),
];

/// Everything outside `tmp/` and `locks/`.
fn published(root: &Path) -> impl PartialEq {
    let mut files = files(root);
    files.retain(|path, _| !path.starts_with(root.join("tmp")));
    files
}

fn check_case(
    (case, make_unusable, is_expected, expected_remedy): (&str, Break, IsExpected, Remedy),
) {
    let dir = tempfile::tempdir().unwrap();
    let (setup, repository) = Setup::new(dir.path());
    let (expected_object, is_named) = make_unusable(&setup);
    let before = published(dir.path());

    let result = prune(&repository);

    let Err(Error::PruneStopped {
        object,
        backup,
        remedy,
        source,
    }) = result
    else {
        panic!("{case}: {result:?}");
    };
    assert_eq!(object, expected_object, "{case}");
    assert_eq!(backup, is_named.then_some(setup.backup), "{case}");
    assert_eq!(remedy, expected_remedy, "{case}");
    assert!(is_expected(&source), "{case}: {source:?}");
    assert!(published(dir.path()) == before, "{case}");
}

#[test]
fn prune_stops_on_any_unusable_object() {
    CASES.into_iter().for_each(check_case);
}

/// The control: nothing else stops it.
#[test]
fn nothing_stops_prune_in_an_intact_repository() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    assert!(prune(&repository).unwrap().has_backups);
}

/// The backup cannot be restored, so it does not say reliably what it needs.
#[test]
fn chunk_or_map_that_does_not_fit_stops_prune() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let backup = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let map = map_ids(&repository, &backup)[0];
    // One chunk more than the map has, and one whose last chunk is shorter than the blob.
    let chunk = u64::from(CHUNK_SIZE);
    for len in [4 * chunk, 3 * chunk - 4096] {
        let copy = copy_repository(root);
        let forged = forge_backup(copy.path(), &repository, len, map);

        let result = prune(&Repository::open(copy.path()).unwrap());

        let Err(Error::PruneStopped {
            backup,
            remedy,
            source,
            object,
        }) = result
        else {
            panic!("{len}: {result:?}");
        };
        assert_eq!(backup, Some(forged), "{len}");
        assert_eq!(remedy, Remedy::ForgetBackup, "{len}");
        assert!(IS_CORRUPT(&source), "{len}: {source:?}");
        let last = packs_of_chunk(root, 2)[0];
        let expected = [ObjectName::Manifest(forged), ObjectName::Pack(last)];
        assert!(
            expected.map(MissingObject::File).contains(&object),
            "{len}: {object}"
        );
    }
}

#[test]
fn storage_that_fails_is_not_blamed_on_an_object() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    let before = published(dir.path());
    let (logged, faults) = open_logged(dir.path());
    let opened = faults.log().len();
    prune(&logged).unwrap();
    let steps = faults.log().len() - opened;
    for step in 0..steps {
        let (logged, faults) = open_logged(dir.path());
        faults.stop_after(faults.log().len() + step);

        let result = prune(&logged);

        assert!(
            matches!(result, Err(Error::Storage { .. })),
            "{step}: {result:?}"
        );
        assert!(published(dir.path()) == before, "{step}");
    }
}
