//! A repository and a target that record what a restore does with them, in one common order, and
//! can delay it, fail it or panic.

use std::fmt;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::error::TargetOp;
use skugga_engine::progress::Progress;
use skugga_engine::report::RestoreReport;
use skugga_engine::restore::restore;
use skugga_engine::target::{BlockTarget, DiskGeometry};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};

/// More than any of the small restores takes.
const TIME_LIMIT: Duration = Duration::from_secs(30);

/// A call that begins. All ranges are in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Open(ObjectName),
    Read(ObjectName, Range<u64>),
    Prepare,
    Write(Range<u64>),
    Zeros(Range<u64>),
    Flush,
}

impl Event {
    pub const fn is_of_storage(&self) -> bool {
        matches!(self, Self::Open(_) | Self::Read(..))
    }

    /// Whether this reads a part of the range of a pack.
    pub fn touches(&self, pack: ObjectId, range: &Range<u64>) -> bool {
        matches!(self, Self::Read(name, read)
            if *name == ObjectName::Pack(pack) && read.start < range.end && range.start < read.end)
    }
}

type Hook = dyn Fn(usize, &Event) -> io::Result<()> + Send + Sync;

/// Clones share their state.
#[derive(Clone)]
pub struct Watch(Arc<State>);

struct State {
    hook: Box<Hook>,
    events: Mutex<Vec<Event>>,
    /// Calls of the storage that have not returned.
    running: AtomicUsize,
    open_files: AtomicUsize,
    /// Opening the repository is not recorded.
    is_on: AtomicBool,
}

/// Counts something until it is dropped.
struct Counted(Watch, fn(&State) -> &AtomicUsize);

impl Drop for Counted {
    fn drop(&mut self) {
        self.1(&self.0.0).fetch_sub(1, Ordering::SeqCst);
    }
}

impl Watch {
    /// Calls `hook` with the number of earlier events at each event. Its error is that of the
    /// call, which then has no effect.
    pub fn new(hook: impl Fn(usize, &Event) -> io::Result<()> + Send + Sync + 'static) -> Self {
        Self(Arc::new(State {
            hook: Box::new(hook),
            events: Mutex::default(),
            running: AtomicUsize::new(0),
            open_files: AtomicUsize::new(0),
            is_on: AtomicBool::new(false),
        }))
    }

    pub fn events(&self) -> Vec<Event> {
        self.0.events.lock().unwrap().clone()
    }

    /// Whether no call of the storage is running and no file is open.
    pub fn is_idle(&self) -> bool {
        let State {
            running,
            open_files,
            ..
        } = &*self.0;
        [running, open_files].map(|it| it.load(Ordering::SeqCst)) == [0, 0]
    }

    fn count(&self, what: fn(&State) -> &AtomicUsize) -> Counted {
        what(&self.0).fetch_add(1, Ordering::SeqCst);
        Counted(self.clone(), what)
    }

    fn begin(&self, event: Event) -> io::Result<()> {
        if !self.0.is_on.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut events = self.0.events.lock().unwrap();
        let number = events.len();
        events.push(event.clone());
        // The hook may take long or panic.
        drop(events);
        (self.0.hook)(number, &event)
    }

    /// Restores to memory in another thread. `Err` is a panic. Fails if that takes too long or
    /// if something still uses the repository afterwards.
    pub fn restore(
        &self,
        root: &Path,
        id: ObjectId,
        cancel: &CancelToken,
    ) -> thread::Result<Restored> {
        let storage = WatchedStorage {
            inner: LocalStorage::new(root),
            watch: self.clone(),
        };
        let repository = Repository::open_in(Box::new(storage)).unwrap();
        self.0.is_on.store(true, Ordering::SeqCst);
        let mut target = MemoryTarget {
            watch: self.clone(),
            bytes: Vec::new(),
        };
        let cancel = cancel.clone();
        let progress = |_: Progress| {};
        let restore = thread::spawn(move || {
            let control = Control {
                progress: &progress,
                cancel: &cancel,
            };
            let result = restore(&repository, &id, &mut target, &control);
            let bytes = target.bytes;
            Restored { result, bytes }
        });
        let start = Instant::now();
        while !restore.is_finished() {
            assert!(start.elapsed() < TIME_LIMIT, "the restore hangs");
            thread::sleep(Duration::from_micros(200));
        }
        let restored = restore.join();
        assert!(self.is_idle(), "a thread goes on");
        restored
    }
}

pub struct Restored {
    pub result: Result<RestoreReport, Error>,
    /// The target. Empty if it was not prepared.
    pub bytes: Vec<u8>,
}

impl Restored {
    /// Why the restore stopped after it had begun to change the target.
    #[track_caller]
    pub fn cause(self) -> Error {
        match self.result {
            Err(Error::IncompleteTarget { source }) => *source,
            other => panic!("expected IncompleteTarget, got {other:?}"),
        }
    }
}

struct MemoryTarget {
    watch: Watch,
    bytes: Vec<u8>,
}

impl MemoryTarget {
    fn part(&mut self, range: Range<u64>) -> &mut [u8] {
        &mut self.bytes[range.start as usize..range.end as usize]
    }
}

impl BlockTarget for MemoryTarget {
    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }

    fn prepare(&mut self, disk: DiskGeometry) -> Result<(), Error> {
        let op = TargetOp::Create;
        let begun = self.watch.begin(Event::Prepare);
        begun.map_err(|source| Error::Target { op, source })?;
        self.bytes = vec![0; disk.len as usize];
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let range = offset..offset + bytes.len() as u64;
        self.watch.begin(Event::Write(range.clone()))?;
        self.part(range).copy_from_slice(bytes);
        Ok(())
    }

    fn write_zeros(&mut self, offset: u64, len: u64) -> io::Result<()> {
        let range = offset..offset + len;
        self.watch.begin(Event::Zeros(range.clone()))?;
        self.part(range).fill(0);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.watch.begin(Event::Flush)
    }
}

struct WatchedFile {
    inner: Box<dyn ReadFile>,
    name: ObjectName,
    watch: Watch,
    _open: Counted,
}

impl ReadFile for WatchedFile {
    fn size(&self) -> io::Result<u64> {
        self.inner.size()
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let _running = self.watch.count(|it| &it.running);
        let range = offset..offset + buf.len() as u64;
        self.watch.begin(Event::Read(self.name, range))?;
        self.inner.read_exact_at(offset, buf)
    }
}

struct WatchedStorage {
    inner: LocalStorage,
    watch: Watch,
}

impl fmt::Debug for WatchedStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl Storage for WatchedStorage {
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
        let _running = self.watch.count(|it| &it.running);
        self.watch.begin(Event::Open(*name))?;
        Ok(Box::new(WatchedFile {
            inner: self.inner.open_read(name)?,
            name: *name,
            watch: self.watch.clone(),
            _open: self.watch.count(|it| &it.open_files),
        }))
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
