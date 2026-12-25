//! Finding backups by the start of their id (image-restore FR-18).

mod common;

use std::fs;
use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_repo::storage::{LocalStorage, LockMode, LockName, ObjectName, Storage};
use imgtool_repo::{Error, Repository};

use common::fault_storage::{FaultStorage, Op};
use common::fixture::create;

const PACK_SIZE: u32 = 256 << 10;

fn id(hex: &str) -> ObjectId {
    ObjectId::from_hex(&format!("{hex:0<32}")).unwrap()
}

/// Adds files with the names of manifests. Their content is damaged.
fn add_manifests(root: &Path, ids: &[ObjectId]) {
    for id in ids {
        let path = root.join(ObjectName::Manifest(*id).to_string());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "damaged").unwrap();
    }
}

#[test]
fn finds_all_ids_that_start_with_the_prefix() {
    let directory = tempfile::tempdir().unwrap();
    let repository = create(directory.path(), PACK_SIZE);
    let find = |prefix: &str| repository.backups_with_prefix(prefix).unwrap();
    assert_eq!(find("abcd"), []);
    let [a, b, c] = ["abcd2", "abcd1f", "abce"].map(id);
    add_manifests(directory.path(), &[a, b, c]);

    let full = a.to_string();
    let cases: [(&str, &[ObjectId]); 9] = [
        // Sorted by id.
        ("abcd", &[b, a]),
        ("ABcD", &[b, a]),
        ("abcd1", &[b]),
        ("abcd1F", &[b]),
        ("abce", &[c]),
        ("abcd3", &[]),
        ("bcd1", &[]),
        (&full, &[a]),
        (&full.to_uppercase(), &[a]),
    ];
    for (prefix, expected) in cases {
        assert_eq!(find(prefix), expected, "{prefix}");
    }
}

#[test]
fn refuses_what_is_no_prefix_of_an_id() {
    let directory = tempfile::tempdir().unwrap();
    let repository = create(directory.path(), PACK_SIZE);
    add_manifests(directory.path(), &[id("abcd")]);
    let too_long = "0".repeat(33);
    for prefix in ["", "abc", "abcg", "abcd ", "+abcd", "äbcd", &too_long] {
        let result = repository.backups_with_prefix(prefix);
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{prefix:?}: {result:?}"
        );
    }
}

#[test]
fn reads_no_manifest() {
    let directory = tempfile::tempdir().unwrap();
    create(directory.path(), PACK_SIZE);
    add_manifests(directory.path(), &[id("abcd")]);
    let storage = FaultStorage::new(directory.path());
    let faults = storage.faults();
    let repository = Repository::open_in(Box::new(storage)).unwrap();

    assert_eq!(repository.backups_with_prefix("abcd").unwrap().len(), 1);

    let is_manifest = |op: &Op| matches!(op, Op::OpenRead(ObjectName::Manifest(_)));
    assert!(!faults.log().iter().any(is_manifest));
}

#[test]
fn refuses_while_something_is_removed() {
    let directory = tempfile::tempdir().unwrap();
    let repository = create(directory.path(), PACK_SIZE);
    let storage = LocalStorage::new(directory.path());
    let lock = storage.lock(LockName::Readers, LockMode::Exclusive);
    let _pruning = lock.unwrap().unwrap();

    let result = repository.backups_with_prefix("abcd");

    assert!(matches!(result, Err(Error::Locked)), "{result:?}");
}
