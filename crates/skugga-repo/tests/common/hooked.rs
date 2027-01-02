//! Local storage that calls a function before it is used, or decides what each read returns.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime};

use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};

type Before = Box<dyn Fn(usize) + Send + Sync>;
type OnRead = Box<dyn Fn(&Read) -> Reply + Send + Sync>;

/// A read of a file, in bytes. Opening it counts as a read of nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Read {
    pub file: ObjectName,
    pub start: u64,
    pub end: u64,
}

impl Read {
    pub const fn is_open(&self) -> bool {
        self.end == 0
    }

    pub fn covers(&self, file: ObjectName, position: u64) -> bool {
        self.file == file && (self.start..self.end).contains(&position)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Content,
    /// The content with the byte at this position of the file inverted.
    Flipped(u64),
    Fail,
}

#[derive(Default)]
struct Hook {
    calls: AtomicUsize,
    /// Not set while the repository is opened.
    before: OnceLock<Before>,
    on_read: OnceLock<OnRead>,
    open_files: AtomicUsize,
}

impl Hook {
    fn call(&self) {
        if let Some(before) = self.before.get() {
            before(self.calls.fetch_add(1, Ordering::Relaxed));
        }
    }

    fn reply(
        &self,
        read: &Read,
        buf: &mut [u8],
        fill: impl FnOnce(&mut [u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let on_read = self.on_read.get();
        match on_read.map_or(Reply::Content, |on_read| on_read(read)) {
            Reply::Content => fill(buf),
            Reply::Flipped(position) => {
                fill(buf)?;
                let byte = &mut buf[(position - read.start) as usize];
                *byte = !*byte;
                Ok(())
            }
            Reply::Fail => Err(io::Error::other("injected fault")),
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

/// Tells how many files of a repository are open.
pub struct OpenFiles(Arc<Hook>);

impl OpenFiles {
    pub fn count(&self) -> usize {
        self.0.open_files.load(Ordering::SeqCst)
    }
}

/// Opens a repository in which `on_read` decides about each read of a file, and whether it can be
/// opened.
pub fn open_with_reads(
    root: &Path,
    on_read: impl Fn(&Read) -> Reply + Send + Sync + 'static,
) -> (Repository, OpenFiles) {
    let hook = Arc::new(Hook::default());
    let storage = HookedStorage {
        inner: LocalStorage::new(root),
        hook: Arc::clone(&hook),
    };
    let repository = Repository::open_in(Box::new(storage)).unwrap();
    assert!(hook.on_read.set(Box::new(on_read)).is_ok());
    (repository, OpenFiles(hook))
}

/// How long the first single read takes. Meanwhile, everything that can be read ahead is.
const STALL: Duration = Duration::from_secs(2);

/// Opens a repository in which verify has once read ahead as much as it may. `data` has the start
/// of each data blob in its pack.
pub fn open_stalled(root: &Path, mut data: Vec<(ObjectName, u64)>) -> Repository {
    data.sort_unstable();
    let first = Mutex::new(First::Unread);
    let on_read = move |read: &Read| {
        let next = data.partition_point(|place| *place < (read.file, read.start));
        let is_data = |(file, at): &(ObjectName, u64)| read.covers(*file, *at);
        match data.get(next).is_some_and(is_data) {
            true => fail_then_stall(&first, read),
            false => Reply::Content,
        }
    };
    open_with_reads(root, on_read).0
}

/// What happened to the first request for data.
enum First {
    Unread,
    Failed(Read),
    ReadAgain,
}

/// Fails the first request. The first of its records that is read alone takes long.
fn fail_then_stall(first: &Mutex<First>, read: &Read) -> Reply {
    let mut state = first.lock().unwrap();
    match *state {
        First::Unread => {
            *state = First::Failed(*read);
            Reply::Fail
        }
        First::Failed(failed) if (failed.file, failed.start) == (read.file, read.start) => {
            *state = First::ReadAgain;
            // The others go on.
            drop(state);
            thread::sleep(STALL);
            Reply::Content
        }
        First::Failed(_) | First::ReadAgain => Reply::Content,
    }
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
        let inner = self.call().open_read(name)?;
        let open = Read {
            file: *name,
            start: 0,
            end: 0,
        };
        self.hook.reply(&open, &mut [], |_| Ok(()))?;
        self.hook.open_files.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(HookedFile {
            inner,
            name: *name,
            hook: Arc::clone(&self.hook),
        }))
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        self.call().list(kind)
    }

    fn list_irregular(&self, kind: ObjectKind) -> io::Result<Vec<ObjectName>> {
        self.call().list_irregular(kind)
    }

    fn is_irregular(&self, name: &ObjectName) -> io::Result<bool> {
        self.call().is_irregular(name)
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
    name: ObjectName,
    hook: Arc<Hook>,
}

impl Drop for HookedFile {
    fn drop(&mut self) {
        self.hook.open_files.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ReadFile for HookedFile {
    fn size(&self) -> io::Result<u64> {
        self.hook.call();
        self.inner.size()
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.hook.call();
        let read = Read {
            file: self.name,
            start: offset,
            end: offset + buf.len() as u64,
        };
        let inner = &mut self.inner;
        self.hook
            .reply(&read, buf, |buf| inner.read_exact_at(offset, buf))
    }
}
