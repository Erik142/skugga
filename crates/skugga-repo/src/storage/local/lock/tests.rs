use std::fs;
use std::time::Duration;

#[cfg(unix)]
use tempfile::TempDir;

#[cfg(unix)]
use super::super::entries;
use super::super::tests::storage;
use super::*;
use crate::storage::Storage;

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

/// A child process has a copy of every descriptor until it executes its program.
#[test]
fn dropped_lock_is_released_although_a_copy_of_its_file_is_open() {
    let (dir, _) = storage();
    let path = dir.path().join("lock");
    let file = File::create(&path).unwrap();
    let _copy = file.try_clone().unwrap();
    let held = HeldLock::try_new(file, LockMode::Exclusive).unwrap();
    let other = File::open(&path).unwrap();
    assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));

    drop(held);

    other.try_lock().unwrap();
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
    // Windows keeps others from reading a locked file.
    drop(held);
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
    // Windows keeps others from reading a locked file, but not from asking for its length.
    let len = || fs::metadata(&path).unwrap().len();
    assert_eq!(len(), 0);

    for _ in 0..2 {
        lock.confirm().unwrap();
        assert_eq!(len(), 1);
    }
    drop(lock);
    assert_eq!(fs::read(&path).unwrap(), [0]);

    let mut unwritable: Box<dyn LockHandle> = Box::new(HeldLock(File::open(&path).unwrap()));
    unwritable.confirm().unwrap_err();
}

/// Nothing may be written to the file of the readers lock.
#[test]
fn check_writes_nothing_and_needs_no_lock_on_a_read_only_file_system() {
    let (dir, storage) = storage();
    let path = dir.path().join("locks/readers");
    for mode in [LockMode::Shared, LockMode::Exclusive] {
        let lock = storage.lock(LockName::Readers, mode).unwrap().unwrap();
        let old = SystemTime::now() - Duration::from_secs(3600);
        File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(old))
            .unwrap();
        let before = lock.modified().unwrap();

        lock.check().unwrap();

        assert_eq!(lock.modified().unwrap(), before, "{mode:?}");
        assert_eq!(fs::metadata(&path).unwrap().len(), 0, "{mode:?}");
    }
    NoLock.check().unwrap();
}

/// The age of a tombstone is measured against this time.
#[test]
fn confirm_renews_the_time_of_the_lock_file() {
    let (dir, storage) = storage();
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let mut lock = lock.unwrap().unwrap();
    // The second time, the byte does not change.
    for round in 0..2 {
        let old = SystemTime::now() - Duration::from_secs(3600);
        let file = File::options()
            .write(true)
            .open(dir.path().join("locks/writer"));
        file.unwrap().set_modified(old).unwrap();
        let before = lock.modified().unwrap();
        assert!(before <= old, "{round}");

        lock.confirm().unwrap();

        let passed = lock.modified().unwrap().duration_since(before).unwrap();
        assert!(passed > Duration::from_secs(3000), "{round}: {passed:?}");
    }
    let no_lock = NoLock.modified().unwrap_err();
    assert_eq!(no_lock.kind(), ErrorKind::ReadOnlyFilesystem);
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
    let grown = fs::write(&victim, b"12");
    // A lock on Windows keeps others from writing, so the file cannot grow there.
    if cfg!(windows) {
        grown.unwrap_err();
        return;
    }
    grown.unwrap();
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
