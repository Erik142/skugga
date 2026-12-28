//! Local storage that calls a function before it is used.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};

type Before = Box<dyn Fn(usize) + Send + Sync>;

#[derive(Default)]
struct Hook {
    calls: AtomicUsize,
    /// Not set while the repository is opened.
    before: OnceLock<Before>,
}

impl Hook {
    fn call(&self) {
        if let Some(before) = self.before.get() {
            before(self.calls.fetch_add(1, Ordering::Relaxed));
        }
    }
}

struct HookedStorage {
    inner: LocalStorage,
    hook: Arc<Hook>,
}

/// Opens a repository that calls `before` with the number of earlier calls, each time before its
/// storage or a file opened for reading is used.
pub fn open_hooked(root: &Path, before: impl Fn(usize) + Send + Sync + 'static) -> Repository {
    let hook = Arc::new(Hook::default());
    let storage = HookedStorage {
        inner: LocalStorage::new(root),
        hook: Arc::clone(&hook),
    };
    let repository = Repository::open_in(Box::new(storage)).unwrap();
    assert!(hook.before.set(Box::new(before)).is_ok());
    repository
}

impl HookedStorage {
    fn call(&self) -> &LocalStorage {
        self.hook.call();
        &self.inner
    }
}

impl fmt::Debug for HookedStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl Storage for HookedStorage {
    fn start_operation(&self) {
        self.call().start_operation();
    }

    /// Asks no file system, so `before` is not called.
    fn lacks_durable_names(&self) -> bool {
        self.inner.lacks_durable_names()
    }

    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        Ok(Box::new(UnflushedFile(self.call().create_tmp(id)?)))
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        self.call().publish(tmp, name)
    }

    /// Flushes nothing, like [`UnflushedFile`].
    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.call().len(name).map(drop)
    }

    /// Flushes nothing, like [`UnflushedFile`].
    fn sync_names(&self, _: &[ObjectName]) -> io::Result<()> {
        self.call();
        Ok(())
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        Ok(Box::new(HookedFile {
            inner: self.call().open_read(name)?,
            hook: Arc::clone(&self.hook),
        }))
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        self.call().list(kind)
    }

    fn list_irregular(&self, kind: ObjectKind) -> io::Result<Vec<ObjectName>> {
        self.call().list_irregular(kind)
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        self.call().len(name)
    }

    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime> {
        self.call().modified(name)
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        self.call().remove(name)
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.call().lock(name, mode)
    }
}

/// Flushing takes long, and no test with this storage loses anything.
struct UnflushedFile(Box<dyn TmpFile>);

impl io::Write for UnflushedFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl TmpFile for UnflushedFile {
    fn sync(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

struct HookedFile {
    inner: Box<dyn ReadFile>,
    hook: Arc<Hook>,
}

impl ReadFile for HookedFile {
    fn size(&self) -> io::Result<u64> {
        self.hook.call();
        self.inner.size()
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.hook.call();
        self.inner.read_exact_at(offset, buf)
    }
}
