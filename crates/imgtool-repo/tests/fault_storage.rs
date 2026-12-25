//! The fault-injecting storage does what it claims. A mode without effect would let the crash
//! tests built on it pass without testing anything.

mod common;

use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::time::{Duration, SystemTime};

use imgtool_format::header::{FileHeader, FileKind, ObjectId};
use imgtool_repo::storage::{LocalStorage, LockMode, LockName, ObjectKind, ObjectName, Storage};

use common::fault_storage::{Damage, FaultStorage, Faults, Loss, NameLoss, Op};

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
    storage.sync_names(&[name]).unwrap();
    lock.confirm().unwrap();
    lock.modified().unwrap();
    storage.modified(&name).unwrap();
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
        Op::SyncNames(vec![name]),
        Op::Confirm,
        Op::LockModified,
        Op::Modified(name),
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
        ("sync_names", storage.sync_names(&[name])),
        ("modified", storage.modified(&name).map(drop)),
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
        ("lock modified", lock.modified().map(drop)),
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
        (ObjectKind::Tombstone, FileKind::Tombstone),
    ] {
        let (dir, storage, faults) = storage();
        faults.full_at(kind, 100);
        let mut other = storage.create_tmp(&OTHER).unwrap();
        let other_kind = match kind {
            ObjectKind::Tombstone => FileKind::Pack,
            _ => FileKind::Tombstone,
        };
        other.write_all(&header(other_kind)).unwrap();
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
fn storage_can_be_full_for_all_kinds_together() {
    let (dir, storage, faults) = storage();
    faults.full(100);
    let mut tmp = storage.create_tmp(&OTHER).unwrap();
    tmp.write_all(&header(FileKind::Pack)).unwrap();
    for kind in [FileKind::Index, FileKind::Tombstone, FileKind::Manifest] {
        let mut tmp = storage.create_tmp(&ID).unwrap();
        let content = [header(kind), vec![0; 100]].concat();
        let error = tmp.write_all(&content).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::StorageFull, "{kind:?}");
        drop(tmp);
        storage.remove(&ObjectName::Tmp(ID)).unwrap();
    }
    assert_eq!(read(dir.path(), ObjectName::Tmp(OTHER)).len(), 64);
    assert!(tmp.write_all(b"x").is_err());
}

const LOSSES: [NameLoss; 2] = [NameLoss::All, NameLoss::Publications];
const OLD: ObjectName = ObjectName::Index(ID);
const NEW: ObjectName = ObjectName::Index(OTHER);

/// Storage with a durable index file, and the time of this file.
fn storage_with_index() -> (tempfile::TempDir, FaultStorage, Faults, SystemTime) {
    let (dir, storage, faults) = storage();
    publish(&storage, OLD, b"old").unwrap();
    storage.sync_names(&[OLD]).unwrap();
    let time = SystemTime::now() - Duration::from_secs(3600);
    let file = fs::File::options()
        .write(true)
        .open(dir.path().join(OLD.to_string()));
    file.unwrap().set_modified(time).unwrap();
    let time = storage.modified(&OLD).unwrap();
    (dir, storage, faults, time)
}

/// The names of the index files, sorted.
fn indexes(storage: &dyn Storage) -> Vec<ObjectName> {
    let files = storage.list(ObjectKind::Index).unwrap();
    let mut names: Vec<_> = files.iter().map(|file| file.name).collect();
    names.sort();
    names
}

#[test]
fn deleting_before_the_replacement_is_durable_loses_data() {
    for loss in LOSSES {
        let (_dir, storage, faults, _) = storage_with_index();
        publish(&storage, NEW, b"new").unwrap();
        storage.remove(&OLD).unwrap();

        faults.lose_names(loss);

        let left: &[_] = match loss {
            NameLoss::All => &[OLD],
            NameLoss::Publications => &[],
        };
        assert_eq!(indexes(&storage), left, "{loss:?}");
    }
}

#[test]
fn deleting_after_the_replacement_is_durable_loses_nothing() {
    for loss in LOSSES {
        let (dir, storage, faults, _) = storage_with_index();
        publish(&storage, NEW, b"new").unwrap();
        storage.sync_names(&[NEW]).unwrap();
        storage.remove(&OLD).unwrap();

        faults.lose_names(loss);

        assert!(indexes(&storage).contains(&NEW), "{loss:?}");
        assert_eq!(read(dir.path(), NEW), b"new", "{loss:?}");

        // Once the removal is durable as well, nothing can bring the old file back.
        let (_dir, storage, faults, _) = storage_with_index();
        storage.remove(&OLD).unwrap();
        storage.sync_names(&[OLD]).unwrap();
        assert_eq!(faults.lose_names(loss), 0, "{loss:?}");
        assert_eq!(indexes(&storage), [], "{loss:?}");
    }
}

#[test]
fn restored_file_has_its_bytes_and_its_time() {
    let (dir, storage, faults, time) = storage_with_index();
    storage.remove(&OLD).unwrap();
    // Published and removed again: both are undone, the last one first.
    publish(&storage, NEW, b"new").unwrap();
    storage.remove(&NEW).unwrap();

    assert_eq!(faults.lose_names(NameLoss::All), 3);

    assert_eq!(indexes(&storage), [OLD]);
    assert_eq!(read(dir.path(), OLD), b"old");
    assert_eq!(storage.modified(&OLD).unwrap(), time);
    // What was published has its name under `tmp/` again.
    assert_eq!(read(dir.path(), ObjectName::Tmp(ID)), b"new");
    assert_eq!(faults.lose_names(NameLoss::All), 0, "lost only once");
}

/// A flush makes everything in the same directory durable, but nothing elsewhere.
#[test]
fn names_are_durable_with_their_directory_or_their_own_flush() {
    let packs = [ObjectName::Pack(ID), ObjectName::Pack(OTHER)];
    let manifest = ObjectName::Manifest(ID);
    let (dir, storage, faults) = storage();
    for name in [packs[0], packs[1], manifest, OLD, NEW] {
        publish(&storage, name, b"content").unwrap();
    }
    storage.sync_names(&[packs[0], NEW]).unwrap();
    storage.sync_published(&manifest).unwrap();

    assert_eq!(faults.lose_names(NameLoss::Publications), 1);

    assert_eq!(indexes(&storage), [OLD, NEW]);
    let exists = |name: ObjectName| dir.path().join(name.to_string()).exists();
    assert_eq!(
        [packs[0], packs[1], manifest].map(exists),
        [true, false, true]
    );
}

#[test]
fn lost_name_and_unflushed_bytes_can_be_combined() {
    let (dir, storage, faults) = storage();
    write_half_flushed(&storage);
    storage.publish(&ID, &OLD).unwrap();

    faults.lose_names(NameLoss::All);
    faults.lose_unflushed(Loss::Drop);

    assert_eq!(read(dir.path(), ObjectName::Tmp(ID)), b"flushed");
}

#[test]
fn clock_shifts_the_times_of_files_and_of_the_lock() {
    let (_dir, storage, faults, _) = storage_with_index();
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let lock = lock.unwrap().unwrap();
    let times = || [storage.modified(&OLD).unwrap(), lock.modified().unwrap()];
    let real = times();
    let shift = Duration::from_secs(100 * 3600);
    faults.set_clock_ahead(100);
    assert_eq!(times(), real.map(|time| time + shift));
    faults.set_clock_ahead(-100);
    assert_eq!(times(), real.map(|time| time - shift));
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
