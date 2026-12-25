//! [`LocalStorage`] with a log of every operation and switchable faults (test plan section 5).
//!
//! An operation is a call of a [`Storage`], [`TmpFile`], [`ReadFile`] or [`LockHandle`] method
//! that reaches the repository. Dropping a handle and `io::Write::flush` are not operations.

// Tests of other crates include this file by its path too.
#[path = "fault_storage/damage.rs"]
mod damage;
#[path = "fault_storage/handles.rs"]
mod handles;
#[path = "fault_storage/names.rs"]
mod names;

use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use imgtool_format::header::ObjectId;
use imgtool_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};

pub use damage::Damage;
use damage::{damage_file, kind_of_content, kind_of_name};
use handles::{FaultLock, FaultReadFile, FaultTmpFile};
use names::Change;

/// Length of the magic bytes that tell what a file under `tmp/` is going to be.
const MAGIC_LEN: usize = 8;

/// One logged operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Lock(LockName, LockMode),
    Confirm,
    LockModified,
    CreateTmp(ObjectId),
    /// The number of bytes offered.
    Write(ObjectId, usize),
    Sync(ObjectId),
    /// The rename from `tmp/` to the final name.
    Publish(ObjectId, ObjectName),
    SyncPublished(ObjectName),
    SyncNames(Vec<ObjectName>),
    OpenRead(ObjectName),
    Size(ObjectName),
    Read(ObjectName),
    List(ObjectKind),
    ListIrregular(ObjectKind),
    Len(ObjectName),
    Modified(ObjectName),
    Remove(ObjectName),
}

/// What a crash does to bytes written after the last flush.
#[derive(Debug, Clone, Copy)]
pub enum Loss {
    /// All of them are lost.
    Drop,
    /// The first half of them, rounded down, survives.
    Cut,
}

/// Which changes of names a crash undoes, of those that were not made durable. A file system may
/// store them in any order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameLoss {
    /// Publications and removals.
    All,
    /// Only publications. The removals happened, which is the worst order for a writer that
    /// replaces a file.
    Publications,
}

/// A file written through this storage.
#[derive(Debug, Default)]
struct Written {
    len: u64,
    flushed: u64,
    magic: Vec<u8>,
}

#[derive(Debug, Default)]
struct State {
    log: Vec<Op>,
    reads: Vec<(ObjectName, u64, u64)>,
    stop_after: Option<usize>,
    confirm_fails: bool,
    /// The kind of file there is limited room for, or `None` for all, and the bytes left.
    room: Option<(Option<ObjectKind>, u64)>,
    damage: Option<(ObjectKind, Damage)>,
    unreadable: Option<ObjectName>,
    undeletable: Option<ObjectName>,
    files: HashMap<ObjectName, Written>,
    /// Changes of names that are not durable, in order.
    changes: Vec<Change>,
    /// Whether only a flush of its directory makes a name durable.
    needs_directory_flush: bool,
    /// Hours by which the clock of the storage is ahead.
    clock_ahead: i64,
    lists_backwards: bool,
}

/// The switches and the log of a [`FaultStorage`], usable after the storage was handed over.
#[derive(Debug, Clone)]
pub struct Faults {
    root: PathBuf,
    state: Arc<Mutex<State>>,
}

impl Faults {
    /// The operations that were let through, in order.
    pub fn log(&self) -> Vec<Op> {
        self.state().log.clone()
    }

    /// File, start and end of each [`Op::Read`], in order.
    pub fn reads(&self) -> Vec<(ObjectName, u64, u64)> {
        self.state().reads.clone()
    }

    /// Lets the first `operations` operations of this storage through and fails all later
    /// ones, without effect on the files. This is a crash, or a storage that disappeared.
    pub fn stop_after(&self, operations: usize) {
        self.state().stop_after = Some(operations);
    }

    /// Ends the effect of [`Faults::stop_after`].
    pub fn recover(&self) {
        self.state().stop_after = None;
    }

    /// From now on a flush of a published file does not make its name durable, which POSIX does
    /// not promise. Only [`Storage::sync_names`] does.
    pub fn names_need_directory_flush(&self) {
        self.state().needs_directory_flush = true;
    }

    pub fn fail_confirm(&self) {
        self.state().confirm_fails = true;
    }

    /// Leaves room for `bytes` more bytes in files of one kind, counted together. A file's
    /// kind is known from its magic bytes, so the first write must contain all of them.
    pub fn full_at(&self, kind: ObjectKind, bytes: u64) {
        self.state().room = Some((Some(kind), bytes));
    }

    /// Leaves room for `bytes` more bytes in files of all kinds together.
    pub fn full(&self, bytes: u64) {
        self.state().room = Some((None, bytes));
    }

    /// Shifts all file times that the storage reports, including that of the lock. A negative
    /// number means that its clock is behind.
    pub fn set_clock_ahead(&self, hours: i64) {
        self.state().clock_ahead = hours;
    }

    /// Lists files in the opposite order from now on. The order is that of the ids otherwise.
    pub fn list_backwards(&self) {
        self.state().lists_backwards = true;
    }

    fn by_storage_clock(&self, time: SystemTime) -> SystemTime {
        let hours = self.state().clock_ahead;
        let shift = Duration::from_secs(hours.unsigned_abs() * 3600);
        if hours < 0 {
            time - shift
        } else {
            time + shift
        }
    }

    pub fn damage_on_publish(&self, kind: ObjectKind, damage: Damage) {
        self.state().damage = Some((kind, damage));
    }

    /// Fails every read of the content of one file, like a bad sector.
    pub fn fail_reads_of(&self, name: ObjectName) {
        self.state().unreadable = Some(name);
    }

    /// Fails every removal of one file, as if somebody had it open on Windows.
    pub fn fail_removal_of(&self, name: ObjectName) {
        self.state().undeletable = Some(name);
    }

    /// Takes away what was written but not flushed. A rename that happened stays, unless
    /// [`Faults::lose_names`] was called before. Returns the number of files that lost something.
    pub fn lose_unflushed(&self, loss: Loss) -> usize {
        let mut state = self.state();
        let mut shortened = 0;
        let unflushed = state.files.iter_mut().filter(|(_, f)| f.len > f.flushed);
        for (name, file) in unflushed {
            file.len = match loss {
                Loss::Drop => file.flushed,
                Loss::Cut => file.flushed + (file.len - file.flushed) / 2,
            };
            let path = self.root.join(name.to_string());
            let handle = fs::OpenOptions::new().write(true).open(path).unwrap();
            handle.set_len(file.len).unwrap();
            shortened += 1;
        }
        shortened
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Logs an operation, or fails it if the storage has stopped.
    fn begin(&self, op: Op) -> io::Result<()> {
        let mut state = self.state();
        if state.stop_after.is_some_and(|n| state.log.len() >= n) {
            return Err(io::Error::other("injected fault: storage stopped"));
        }
        state.log.push(op);
        Ok(())
    }

    /// How many bytes of `buf` still fit into the file.
    fn fitting(&self, name: ObjectName, buf: &[u8]) -> io::Result<usize> {
        let state = self.state();
        let Some((kind, room)) = state.room else {
            return Ok(buf.len());
        };
        let written = state.files.get(&name).map_or(&[][..], |file| &file.magic);
        let magic: Vec<u8> = written.iter().chain(buf).take(MAGIC_LEN).copied().collect();
        if kind.is_some() && kind_of_content(&magic) != kind {
            return Ok(buf.len());
        }
        if room == 0 && !buf.is_empty() {
            return Err(ErrorKind::StorageFull.into());
        }
        Ok(usize::try_from(room).map_or(buf.len(), |room| room.min(buf.len())))
    }

    fn wrote(&self, name: ObjectName, bytes: &[u8]) {
        let state = &mut *self.state();
        let file = state.files.entry(name).or_default();
        file.len += bytes.len() as u64;
        let missing = MAGIC_LEN - file.magic.len();
        file.magic.extend(bytes.iter().take(missing));
        if let Some((kind, room)) = &mut state.room
            && (kind.is_none() || kind_of_content(&file.magic) == *kind)
        {
            *room = room.saturating_sub(bytes.len() as u64);
        }
    }

    fn flushed(&self, name: ObjectName) {
        if let Some(file) = self.state().files.get_mut(&name) {
            file.flushed = file.len;
        }
    }

    /// Follows the rename and applies the damage meant for this kind of file.
    ///
    /// The rename itself does not count as a flush of the content, so that a writer which
    /// does not flush before publishing loses it in [`Faults::lose_unflushed`].
    fn published(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        let mut state = self.state();
        if let Some(file) = state.files.remove(&ObjectName::Tmp(*tmp)) {
            state.files.insert(*name, file);
        }
        let (tmp, name) = (*tmp, *name);
        state.changes.push(Change::Published { tmp, name });
        match state.damage {
            Some((kind, damage)) if Some(kind) == kind_of_name(&name) => {
                damage_file(&self.root.join(name.to_string()), damage)
            }
            _ => Ok(()),
        }
    }
}

/// Local storage whose faults are controlled through [`Faults`].
#[derive(Debug)]
pub struct FaultStorage {
    inner: LocalStorage,
    faults: Faults,
}

impl FaultStorage {
    /// Uses an existing repository directory, with all faults off.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            inner: LocalStorage::new(root.clone()),
            faults: Faults {
                root,
                state: Arc::default(),
            },
        }
    }

    pub fn faults(&self) -> Faults {
        self.faults.clone()
    }
}

impl Storage for FaultStorage {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        self.faults.begin(Op::CreateTmp(*id))?;
        let inner = self.inner.create_tmp(id)?;
        let name = ObjectName::Tmp(*id);
        self.faults.state().files.insert(name, Written::default());
        Ok(Box::new(FaultTmpFile {
            inner,
            id: *id,
            faults: self.faults(),
        }))
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        self.faults.begin(Op::Publish(*tmp, *name))?;
        self.inner.publish(tmp, name)?;
        self.faults.published(tmp, name)
    }

    /// Opens the file like [`LocalStorage`], but flushes nothing, because losses are simulated.
    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.faults.begin(Op::SyncPublished(*name))?;
        let path = self.faults.root.join(name.to_string());
        fs::OpenOptions::new().write(true).open(path)?;
        self.faults.synced_name(name);
        Ok(())
    }

    /// Flushes nothing, because losses are simulated.
    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        self.faults.begin(Op::SyncNames(names.to_vec()))?;
        self.faults.synced_directories_of(names);
        Ok(())
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        self.faults.begin(Op::OpenRead(*name))?;
        Ok(Box::new(FaultReadFile {
            inner: self.inner.open_read(name)?,
            name: *name,
            faults: self.faults(),
        }))
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        self.faults.begin(Op::List(kind))?;
        let mut found = self.inner.list(kind)?;
        found.sort_by_key(|file| file.name);
        if self.faults.state().lists_backwards {
            found.reverse();
        }
        Ok(found)
    }

    fn list_irregular(&self, kind: ObjectKind) -> io::Result<Vec<ObjectName>> {
        self.faults.begin(Op::ListIrregular(kind))?;
        self.inner.list_irregular(kind)
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        self.faults.begin(Op::Len(*name))?;
        self.inner.len(name)
    }

    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime> {
        self.faults.begin(Op::Modified(*name))?;
        let modified = self.inner.modified(name)?;
        Ok(self.faults.by_storage_clock(modified))
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        self.faults.begin(Op::Remove(*name))?;
        if self.faults.state().undeletable == Some(*name) {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.faults.removing(*name, || self.inner.remove(name))
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.faults.begin(Op::Lock(name, mode))?;
        let held = self.inner.lock(name, mode)?;
        Ok(held.map(|inner| {
            let faults = self.faults();
            Box::new(FaultLock { inner, faults }) as Box<dyn LockHandle>
        }))
    }
}
