//! The fault-injecting storage does what it claims. A mode without effect would let the crash
//! tests built on it pass without testing anything.

mod common;

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::Path;

use imgtool_format::header::{FileHeader, FileKind, ObjectId};
use imgtool_repo::storage::{LocalStorage, LockMode, LockName, ObjectKind, ObjectName, Storage};

use common::fault_storage::{Damage, FaultStorage, Faults, Loss, Op};

const ID: ObjectId = ObjectId::from_bytes([1; 16]);
const OTHER: ObjectId = ObjectId::from_bytes([2; 16]);

fn storage() -> (tempfile::TempDir, FaultStorage, Faults) {
    let dir = tempfile::tempdir().unwrap();
    let storage = FaultStorage::new(dir.path());
    let faults = storage.faults();
    (dir, storage, faults)
}

fn read(root: &Path, name: ObjectName) -> Vec<u8> {
    fs::read(root.join(name.to_string())).unwrap()
}

/// The bytes a file of the given kind starts with.
fn header(kind: FileKind) -> Vec<u8> {
    FileHeader::new(ID, ID).encode(kind).to_vec()
}

fn publish(storage: &dyn Storage, name: ObjectName, content: &[u8]) -> io::Result<()> {
    let mut tmp = storage.create_tmp(&ID)?;
    tmp.write_all(content)?;
    tmp.sync()?;
    drop(tmp);
    storage.publish(&ID, &name)
}

#[test]
fn log_records_operations_in_order() {
    let (_dir, storage, faults) = storage();
    let name = ObjectName::Pack(OTHER);

    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let mut lock = lock.unwrap().unwrap();
    publish(&storage, name, b"content").unwrap();
    storage.sync_published(&name).unwrap();
    lock.confirm().unwrap();
    let mut file = storage.open_read(&name).unwrap();
    file.size().unwrap();
    file.read_exact_at(0, &mut [0; 7]).unwrap();
    storage.len(&name).unwrap();
    storage.list(ObjectKind::Pack).unwrap();
    storage.remove(&name).unwrap();

    let expected = [
        Op::Lock(LockName::Writer, LockMode::Exclusive),
        Op::CreateTmp(ID),
        Op::Write(ID, 7),
        Op::Sync(ID),
        Op::Publish(ID, name),
        Op::SyncPublished(name),
        Op::Confirm,
        Op::OpenRead(name),
        Op::Size(name),
        Op::Read(name),
        Op::Len(name),
        Op::List(ObjectKind::Pack),
        Op::Remove(name),
    ];
    assert_eq!(faults.log(), expected);
}

#[test]
fn every_operation_fails_after_the_stop_and_works_after_recovery() {
    let (dir, storage, faults) = storage();
    let name = ObjectName::Pack(OTHER);
    publish(&storage, name, b"content").unwrap();
    let mut lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let lock = lock.as_mut().unwrap().as_mut().unwrap();
    let mut file = storage.open_read(&name).unwrap();
    let mut tmp = storage.create_tmp(&ID).unwrap();
    let done = faults.log().len();
    faults.stop_after(done);

    let failures = [
        ("create_tmp", storage.create_tmp(&OTHER).map(drop)),
        ("write", tmp.write_all(b"x")),
        ("sync", tmp.sync()),
        ("publish", storage.publish(&ID, &ObjectName::Index(ID))),
        ("sync_published", storage.sync_published(&name)),
        ("open_read", storage.open_read(&name).map(drop)),
        ("size", file.size().map(drop)),
        ("read", file.read_exact_at(0, &mut [0; 1])),
        ("list", storage.list(ObjectKind::Pack).map(drop)),
        ("len", storage.len(&name).map(drop)),
        ("remove", storage.remove(&name)),
        (
            "lock",
            storage.lock(LockName::Readers, LockMode::Shared).map(drop),
        ),
        ("confirm", lock.confirm()),
    ];

    for (operation, result) in failures {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Other, "{operation}");
    }
    assert_eq!(faults.log().len(), done);
    assert_eq!(read(dir.path(), name), b"content");
    assert_eq!(read(dir.path(), ObjectName::Tmp(ID)), b"");

    faults.recover();
    tmp.write_all(b"x").unwrap();
    assert_eq!(storage.len(&name).unwrap(), 7);
}

/// Leaves `tmp/<ID>` with seven flushed bytes followed by four unflushed ones.
fn write_half_flushed(storage: &dyn Storage) {
    let mut tmp = storage.create_tmp(&ID).unwrap();
    tmp.write_all(b"flushed").unwrap();
    tmp.sync().unwrap();
    tmp.write_all(b"1234").unwrap();
}

#[test]
fn unflushed_bytes_are_dropped_or_cut() {
    for (loss, kept) in [(Loss::Drop, &b"flushed"[..]), (Loss::Cut, b"flushed12")] {
        let (dir, storage, faults) = storage();
        let published = ObjectName::Pack(OTHER);
        publish(&storage, ObjectName::Index(OTHER), b"all flushed").unwrap();
        write_half_flushed(&storage);
        storage.publish(&ID, &published).unwrap();
        write_half_flushed(&storage);

        faults.lose_unflushed(loss);

        assert_eq!(read(dir.path(), published), kept, "{loss:?}");
        assert_eq!(read(dir.path(), ObjectName::Tmp(ID)), kept, "{loss:?}");
        let flushed = read(dir.path(), ObjectName::Index(OTHER));
        assert_eq!(flushed, b"all flushed", "{loss:?}");
    }
}

#[test]
fn storage_is_full_at_the_chosen_byte_of_the_chosen_kind() {
    for (kind, file_kind) in [
        (ObjectKind::Pack, FileKind::Pack),
        (ObjectKind::Index, FileKind::Index),
        (ObjectKind::Manifest, FileKind::Manifest),
    ] {
        let (dir, storage, faults) = storage();
        faults.full_at(kind, 100);
        let mut other = storage.create_tmp(&OTHER).unwrap();
        other.write_all(&header(FileKind::Tombstone)).unwrap();
        other.write_all(&[0; 200]).unwrap();

        let mut tmp = storage.create_tmp(&ID).unwrap();
        tmp.write_all(&header(file_kind)).unwrap();
        let error = tmp.write_all(&[0; 200]).unwrap_err();

        assert_eq!(error.kind(), ErrorKind::StorageFull, "{kind:?}");
        let written = read(dir.path(), ObjectName::Tmp(ID));
        assert_eq!(written.len(), 100, "{kind:?}");
    }
}

#[test]
fn lock_confirmation_fails() {
    let (_dir, storage, faults) = storage();
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let mut lock = lock.unwrap().unwrap();
    lock.confirm().unwrap();

    faults.fail_confirm();

    assert!(lock.confirm().is_err());
    assert!(storage.list(ObjectKind::Tmp).is_ok());
}

#[test]
fn one_file_is_unreadable() {
    let (_dir, storage, faults) = storage();
    let names = [ObjectName::Index(ID), ObjectName::Index(OTHER)];
    for name in names {
        publish(&storage, name, b"content").unwrap();
    }
    faults.fail_reads_of(names[0]);

    let read = |name| {
        let mut file = storage.open_read(&name).unwrap();
        file.read_exact_at(0, &mut [0; 7])
    };

    assert_eq!(read(names[0]).unwrap_err().kind(), ErrorKind::Other);
    read(names[1]).unwrap();
}

#[test]
fn published_file_is_truncated_or_altered() {
    for (damage, expected) in [
        (Damage::Truncate, vec![1, 2]),
        (Damage::Alter, vec![1, !2, 3]),
    ] {
        let (dir, storage, faults) = storage();
        faults.damage_on_publish(ObjectKind::Manifest, damage);

        publish(&storage, ObjectName::Pack(OTHER), &[1, 2, 3]).unwrap();
        publish(&storage, ObjectName::Manifest(OTHER), &[1, 2, 3]).unwrap();

        let manifest = read(dir.path(), ObjectName::Manifest(OTHER));
        assert_eq!(manifest, expected, "{damage:?}");
        assert_eq!(read(dir.path(), ObjectName::Pack(OTHER)), [1, 2, 3]);
    }
}

#[test]
fn locks_are_released_on_drop_also_after_a_crash() {
    for crash in [false, true] {
        let (dir, storage, faults) = storage();
        let other = LocalStorage::new(dir.path());
        let take = || other.lock(LockName::Writer, LockMode::Exclusive).unwrap();
        let held = storage.lock(LockName::Writer, LockMode::Exclusive).unwrap();
        assert!(held.is_some());
        if crash {
            faults.stop_after(faults.log().len());
        }
        assert!(take().is_none(), "crash: {crash}");

        drop(held);

        assert!(take().is_some(), "crash: {crash}");
    }
}
