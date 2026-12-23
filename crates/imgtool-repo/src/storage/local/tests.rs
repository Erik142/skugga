use tempfile::TempDir;

use super::*;

const ID: ObjectId = ObjectId::from_bytes([0xab; 16]);
const HEX: &str = "abababababababababababababababab";

fn storage() -> (TempDir, LocalStorage) {
    let dir = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(dir.path());
    (dir, storage)
}

fn publish(storage: &LocalStorage, name: ObjectName, content: &[u8]) -> io::Result<()> {
    let mut tmp = storage.create_tmp(&ID)?;
    tmp.write_all(content)?;
    tmp.sync()?;
    drop(tmp);
    storage.publish(&ID, &name)
}

fn put(dir: &TempDir, relative: &str) {
    let path = dir.path().join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"12345").unwrap();
}

#[test]
fn objects_have_the_specified_paths() {
    for (name, path) in [
        (ObjectName::Config, "repo.cfg".to_owned()),
        (ObjectName::Pack(ID), format!("packs/ab/{HEX}.pack")),
        (ObjectName::Index(ID), format!("index/{HEX}.idx")),
        (ObjectName::Manifest(ID), format!("manifests/{HEX}.man")),
        (ObjectName::Tombstone(ID), format!("tombstones/{HEX}.tomb")),
    ] {
        let (dir, storage) = storage();
        publish(&storage, name, b"content").unwrap();

        assert_eq!(name.to_string(), path);
        assert_eq!(fs::read(dir.path().join(&path)).unwrap(), b"content");
        assert_eq!(storage.len(&name).unwrap(), 7);
        assert_eq!(storage.list(ObjectKind::Tmp).unwrap(), []);

        let mut file = storage.open_read(&name).unwrap();
        let mut end = [0; 4];
        file.read_exact_at(3, &mut end).unwrap();
        assert_eq!((file.size().unwrap(), &end), (7, b"tent"));
        let past_end = file.read_exact_at(4, &mut end).unwrap_err();
        assert_eq!(past_end.kind(), ErrorKind::UnexpectedEof);

        storage.remove(&name).unwrap();
        let missing = storage.len(&name).unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
    }
}

#[test]
fn list_ignores_names_outside_the_pattern() {
    let (dir, storage) = storage();
    let other = "00112233445566778899aabbccddeeff";
    for relative in [
        format!("packs/ab/{HEX}.pack"),
        format!("packs/00/{other}.pack"),
        format!("packs/00/{HEX}.pack"),
        format!("packs/ab/{HEX}.idx"),
        format!("packs/{HEX}.pack"),
        format!("index/{HEX}.idx"),
        format!("index/{HEX}"),
        format!("index/{HEX}.idx.bak"),
        format!("index/{}.idx", HEX.to_uppercase()),
        format!("tmp/{other}"),
        "tmp/.DS_Store".to_owned(),
    ] {
        put(&dir, &relative);
    }
    fs::create_dir_all(dir.path().join(format!("manifests/{HEX}.man"))).unwrap();

    let list = |kind| {
        let mut found: Vec<_> = storage
            .list(kind)
            .unwrap()
            .into_iter()
            .inspect(|object| assert_eq!(object.len, 5))
            .map(|object| object.name)
            .collect();
        found.sort();
        found
    };
    let other = ObjectId::from_hex(other).unwrap();
    let packs = [ObjectName::Pack(other), ObjectName::Pack(ID)];
    assert_eq!(list(ObjectKind::Pack), packs);
    assert_eq!(list(ObjectKind::Tmp), [ObjectName::Tmp(other)]);
    assert_eq!(list(ObjectKind::Manifest), []);
    assert_eq!(list(ObjectKind::Tombstone), []);
}

#[test]
fn existing_tmp_file_is_not_overwritten() {
    let (_dir, storage) = storage();
    drop(storage.create_tmp(&ID).unwrap());
    let error = storage.create_tmp(&ID).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::AlreadyExists);
}

#[test]
fn clear_tmp_removes_files_of_any_name_but_no_directories() {
    let (dir, storage) = storage();
    storage.clear_tmp().unwrap();
    for relative in [&format!("tmp/{HEX}"), "tmp/.DS_Store", "tmp/dir/file"] {
        put(&dir, relative);
    }

    storage.clear_tmp().unwrap();

    let left = entries(&dir.path().join("tmp")).unwrap();
    let left: Vec<_> = left.iter().map(DirEntry::file_name).collect();
    assert_eq!(left, ["dir"]);
    assert!(dir.path().join("tmp/dir/file").exists());
}

#[cfg(unix)]
#[test]
fn clear_tmp_does_not_follow_links() {
    use std::os::unix::fs::symlink;
    let (dir, storage) = storage();
    let outside = tempfile::tempdir().unwrap();
    put(&outside, "file");
    let tmp = dir.path().join("tmp");

    symlink(outside.path(), &tmp).unwrap();
    let error = storage.clear_tmp().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotADirectory);

    fs::remove_file(&tmp).unwrap();
    fs::create_dir(&tmp).unwrap();
    symlink(outside.path(), tmp.join("link")).unwrap();
    storage.clear_tmp().unwrap();
    assert_eq!(entries(&tmp).unwrap().len(), 0);
    assert!(outside.path().join("file").exists());
}

#[test]
fn missing_repository_directory_is_an_error_and_never_recreated() {
    let (dir, storage) = storage();
    let root = dir.path().to_owned();
    dir.close().unwrap();

    let create = storage.create_tmp(&ID).err().unwrap();
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let list = storage.list(ObjectKind::Manifest);
    let clear = storage.clear_tmp();

    assert_eq!(create.kind(), ErrorKind::NotFound);
    assert_eq!(lock.err().unwrap().kind(), ErrorKind::NotFound);
    assert_eq!(list.unwrap_err().kind(), ErrorKind::NotFound);
    assert_eq!(clear.unwrap_err().kind(), ErrorKind::NotFound);
    assert!(!root.exists());
}

#[test]
fn locks_exclude_each_other_until_dropped() {
    use LockMode::{Exclusive, Shared};
    let (_dir, storage) = storage();
    let take = |name, mode| storage.lock(name, mode).unwrap();

    for (held, wanted, granted) in [
        (Exclusive, Exclusive, false),
        (Exclusive, Shared, false),
        (Shared, Exclusive, false),
        (Shared, Shared, true),
    ] {
        let holder = take(LockName::Readers, held);
        assert!(holder.is_some());
        let second = take(LockName::Readers, wanted);
        assert_eq!(second.is_some(), granted, "{held:?} then {wanted:?}");
        assert!(take(LockName::Writer, Exclusive).is_some());
    }

    let mut writer = take(LockName::Writer, Exclusive).unwrap();
    writer.confirm().unwrap();
}

#[test]
fn writer_lock_provides_the_readers_lock_file() {
    use LockMode::Exclusive;
    let (dir, storage) = storage();
    let readers = dir.path().join("locks/readers");
    let writer = storage.lock(LockName::Writer, Exclusive).unwrap();
    assert!(writer.is_some());
    assert!(readers.exists());

    // A refused writer changes nothing.
    fs::remove_file(&readers).unwrap();
    assert!(storage.lock(LockName::Writer, Exclusive).unwrap().is_none());
    assert!(!readers.exists());

    // An existing file is left alone, also while it is locked.
    drop(writer);
    fs::write(&readers, b"content").unwrap();
    let held = storage.lock(LockName::Readers, Exclusive).unwrap();
    assert!(held.is_some());
    assert!(storage.lock(LockName::Writer, Exclusive).unwrap().is_some());
    assert_eq!(fs::read(&readers).unwrap(), b"content");
}

/// Runs `action` while nobody may write to the repository.
#[cfg(unix)]
fn without_write_access<T>(dir: &TempDir, action: impl FnOnce() -> T) -> T {
    use std::os::unix::fs::PermissionsExt;
    let locks = dir.path().join("locks");
    let set = |path: &Path, mode| {
        if path.exists() {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
    };
    let files = [locks.join("readers"), locks.join("writer")];
    files.iter().for_each(|file| set(file, 0o444));
    [&locks, dir.path()].iter().for_each(|dir| set(dir, 0o555));
    let result = action();
    // Otherwise the directory could not be deleted.
    [dir.path(), &locks].iter().for_each(|dir| set(dir, 0o755));
    files.iter().for_each(|file| set(file, 0o644));
    result
}

#[cfg(unix)]
#[test]
fn shared_lock_needs_no_write_access() {
    use LockMode::{Exclusive, Shared};
    let (dir, storage) = storage();
    let take = |mode| storage.lock(LockName::Readers, mode);
    let holder = take(Exclusive).unwrap();
    assert!(holder.is_some());

    let contended = without_write_access(&dir, || take(Shared).map(|lock| lock.is_some()));
    assert!(!contended.unwrap(), "the exclusive lock was ignored");

    drop(holder);
    let (shared, exclusive) = without_write_access(&dir, || (take(Shared), take(Exclusive)));
    let shared = shared.unwrap();
    assert!(shared.is_some());
    assert_eq!(exclusive.err().unwrap().kind(), ErrorKind::PermissionDenied);
    // The lock is real: with write access, it keeps an exclusive one away.
    assert!(take(Exclusive).unwrap().is_none());
    drop(shared);
    assert!(take(Exclusive).unwrap().is_some());
}

/// Somebody else may be able to create the lock file, so there is no safe way to go on.
#[cfg(unix)]
#[test]
fn shared_lock_is_refused_if_its_file_may_not_be_created() {
    let (dir, storage) = storage();
    let take = || storage.lock(LockName::Readers, LockMode::Shared);
    let without_directory = without_write_access(&dir, take);
    fs::create_dir(dir.path().join("locks")).unwrap();
    let without_file = without_write_access(&dir, take);
    for result in [without_directory, without_file] {
        assert_eq!(result.err().unwrap().kind(), ErrorKind::PermissionDenied);
    }
}

#[test]
fn shared_lock_is_only_skipped_on_a_read_only_file_system() {
    let (dir, _) = storage();
    let path = dir.path().join("readers");
    let open = |kind: ErrorKind| open_shared_lock(&path, || Err(kind.into()));

    assert!(open(ErrorKind::ReadOnlyFilesystem).unwrap().is_none());
    for kind in [
        ErrorKind::PermissionDenied,
        ErrorKind::NotFound,
        ErrorKind::StorageFull,
        ErrorKind::Other,
    ] {
        assert_eq!(open(kind).unwrap_err().kind(), kind);
    }

    // An existing file is always used.
    fs::write(&path, b"").unwrap();
    assert!(open(ErrorKind::ReadOnlyFilesystem).unwrap().is_some());
}

/// Without the write, a lock that was lost with the connection would go unnoticed.
#[test]
fn confirm_writes_to_the_lock_file() {
    let (dir, storage) = storage();
    let path = dir.path().join("locks/writer");
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let mut lock = lock.unwrap().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"");

    for _ in 0..2 {
        lock.confirm().unwrap();
        assert_eq!(fs::read(&path).unwrap(), [0]);
    }

    let mut unwritable: Box<dyn LockHandle> = Box::new(File::open(&path).unwrap());
    unwritable.confirm().unwrap_err();
}

#[cfg(unix)]
#[test]
fn linked_lock_files_are_refused() {
    use std::os::unix::fs::symlink;
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim");
    fs::write(&victim, b"x").unwrap();
    let absent = outside.path().join("absent");

    for (name, file) in [(LockName::Writer, "writer"), (LockName::Readers, "readers")] {
        for target in [&victim, &absent] {
            let (dir, storage) = storage();
            fs::create_dir(dir.path().join("locks")).unwrap();
            symlink(target, dir.path().join("locks").join(file)).unwrap();
            let modes = [LockMode::Exclusive, LockMode::Shared];
            let refused = modes.map(|mode| storage.lock(name, mode).is_err());
            assert_eq!(refused, [true, true], "{name:?} {target:?}");
        }
    }
    assert_eq!(fs::read(&victim).unwrap(), b"x");
    assert!(!absent.exists());
}

#[cfg(unix)]
#[test]
fn linked_locks_directory_is_refused() {
    let (dir, storage) = storage();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("locks")).unwrap();
    for name in [LockName::Writer, LockName::Readers] {
        for mode in [LockMode::Exclusive, LockMode::Shared] {
            let error = storage.lock(name, mode).err().unwrap();
            assert_eq!(error.kind(), ErrorKind::NotADirectory, "{name:?} {mode:?}");
        }
    }
    assert_eq!(entries(outside.path()).unwrap().len(), 0);
}

/// A hard link is a regular file, but the file of another program is hardly ever this short.
#[test]
fn writer_lock_file_with_content_is_refused_and_kept() {
    let (dir, storage) = storage();
    let victim = dir.path().join("victim");
    fs::write(&victim, b"12").unwrap();
    fs::create_dir(dir.path().join("locks")).unwrap();
    let path = dir.path().join("locks/writer");
    fs::hard_link(&victim, &path).unwrap();
    let take = || storage.lock(LockName::Writer, LockMode::Exclusive);

    assert_eq!(take().err().unwrap().kind(), ErrorKind::InvalidData);

    // It may also grow after the lock was taken.
    fs::write(&victim, b"1").unwrap();
    let mut lock = take().unwrap().unwrap();
    fs::write(&victim, b"12").unwrap();
    assert_eq!(lock.confirm().unwrap_err().kind(), ErrorKind::InvalidData);
    assert_eq!(fs::read(&victim).unwrap(), b"12");
}

#[cfg(unix)]
#[test]
fn lock_file_must_be_a_regular_file() {
    use std::os::unix::net::UnixListener;
    let (dir, storage) = storage();
    fs::create_dir_all(dir.path().join("locks/readers")).unwrap();
    let _socket = UnixListener::bind(dir.path().join("locks/writer"));
    for name in [LockName::Writer, LockName::Readers] {
        for mode in [LockMode::Exclusive, LockMode::Shared] {
            assert!(storage.lock(name, mode).is_err(), "{name:?} {mode:?}");
        }
    }
}
