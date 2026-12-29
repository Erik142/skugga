//! A repository and a target that call a function whenever a restore uses them.

use std::fmt;
use std::io;
use std::path::Path;
use std::time::SystemTime;

use skugga_engine::Error;
use skugga_engine::target::{BlockTarget, DiskGeometry};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};

struct HookedStorage {
    inner: LocalStorage,
    on_read: Box<dyn Fn() + Send + Sync>,
}

/// Opens a repository that calls `on_read` each time before it opens a file for reading.
pub fn open_hooked(root: &Path, on_read: impl Fn() + Send + Sync + 'static) -> Repository {
    let storage = HookedStorage {
        inner: LocalStorage::new(root),
        on_read: Box::new(on_read),
    };
    Repository::open_in(Box::new(storage)).unwrap()
}

impl fmt::Debug for HookedStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl Storage for HookedStorage {
    fn start_operation(&self) {
        self.inner.start_operation();
    }

    fn lacks_durable_names(&self) -> bool {
        self.inner.lacks_durable_names()
    }

    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        self.inner.create_tmp(id)
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        self.inner.publish(tmp, name)
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.inner.sync_published(name)
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        self.inner.sync_names(names)
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        (self.on_read)();
        self.inner.open_read(name)
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        self.inner.list(kind)
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        self.inner.len(name)
    }

    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime> {
        self.inner.modified(name)
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        self.inner.remove(name)
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.inner.lock(name, mode)
    }
}

/// Calls `before` with the number of earlier operations before each operation.
pub struct HookedTarget<T, F> {
    pub inner: T,
    pub before: F,
    pub operations: usize,
}

impl<T: BlockTarget, F: FnMut(usize)> HookedTarget<T, F> {
    pub fn new(inner: T, before: F) -> Self {
        Self {
            inner,
            before,
            operations: 0,
        }
    }

    fn call(&mut self) -> &mut T {
        (self.before)(self.operations);
        self.operations += 1;
        &mut self.inner
    }
}

impl<T: BlockTarget, F: FnMut(usize)> BlockTarget for HookedTarget<T, F> {
    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        self.inner.expect_outside(repository)
    }

    fn prepare(&mut self, disk: DiskGeometry) -> Result<(), Error> {
        self.call().prepare(disk)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        self.call().write_at(offset, bytes)
    }

    fn write_zeros(&mut self, offset: u64, len: u64) -> io::Result<()> {
        self.call().write_zeros(offset, len)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.call().flush()
    }
}
