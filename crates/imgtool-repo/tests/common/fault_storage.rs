//! [`LocalStorage`] with a log of every operation and switchable faults (test plan section 5).
//!
//! An operation is a call of a [`Storage`], [`TmpFile`], [`ReadFile`] or [`LockHandle`] method
//! that reaches the repository. Dropping a handle and `io::Write::flush` are not operations.

use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use imgtool_format::header::{FileHeader, FileKind, ObjectId};
use imgtool_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};

/// Length of the magic bytes that tell what a file under `tmp/` is going to be.
const MAGIC_LEN: usize = 8;

/// One logged operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Lock(LockName, LockMode),
    Confirm,
    CreateTmp(ObjectId),
    /// The number of bytes offered.
    Write(ObjectId, usize),
    Sync(ObjectId),
    /// The rename from `tmp/` to the final name.
    Publish(ObjectId, ObjectName),
    SyncPublished(ObjectName),
    OpenRead(ObjectName),
    Size(ObjectName),
    Read(ObjectName),
    List(ObjectKind),
    Len(ObjectName),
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

/// How a file is damaged right after it is published.
#[derive(Debug, Clone, Copy)]
pub enum Damage {
    /// The last byte is removed.
    Truncate,
    /// The middle byte is inverted.
    Alter,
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
    /// The kind of file there is limited room for, and the bytes left.
    room: Option<(ObjectKind, u64)>,
    damage: Option<(ObjectKind, Damage)>,
    unreadable: Option<ObjectName>,
    files: HashMap<ObjectName, Written>,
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

    pub fn fail_confirm(&self) {
        self.state().confirm_fails = true;
    }

    /// Leaves room for `bytes` more bytes in files of one kind, counted together. A file's
    /// kind is known from its magic bytes, so the first write must contain all of them.
    pub fn full_at(&self, kind: ObjectKind, bytes: u64) {
        self.state().room = Some((kind, bytes));
    }

    pub fn damage_on_publish(&self, kind: ObjectKind, damage: Damage) {
        self.state().damage = Some((kind, damage));
    }

    /// Fails every read of the content of one file, like a bad sector.
    pub fn fail_reads_of(&self, name: ObjectName) {
        self.state().unreadable = Some(name);
    }

    /// Takes away what was written but not flushed. A rename that happened stays. Returns the
    /// number of files that lost something.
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
        if kind_of_content(&magic) != Some(kind) {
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
            && kind_of_content(&file.magic) == Some(*kind)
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
        match state.damage {
            Some((kind, damage)) if Some(kind) == kind_of_name(name) => {
                damage_file(&self.root.join(name.to_string()), damage)
            }
            _ => Ok(()),
        }
    }
}

fn damage_file(path: &Path, damage: Damage) -> io::Result<()> {
    let mut bytes = fs::read(path)?;
    let middle = bytes.len() / 2;
    match damage {
        Damage::Truncate => drop(bytes.pop()),
        Damage::Alter => bytes.iter_mut().skip(middle).take(1).for_each(|b| *b = !*b),
    }
    fs::write(path, bytes)
}

fn kind_of_content(magic: &[u8]) -> Option<ObjectKind> {
    let id = ObjectId::from_bytes([0; 16]);
    [
        (FileKind::Pack, ObjectKind::Pack),
        (FileKind::Index, ObjectKind::Index),
        (FileKind::Manifest, ObjectKind::Manifest),
        (FileKind::Tombstone, ObjectKind::Tombstone),
    ]
    .into_iter()
    .find(|&(file, _)| FileHeader::new(id, id).encode(file)[..MAGIC_LEN] == *magic)
    .map(|(_, kind)| kind)
}

fn kind_of_name(name: &ObjectName) -> Option<ObjectKind> {
    match name {
        ObjectName::Config => None,
        ObjectName::Pack(_) => Some(ObjectKind::Pack),
        ObjectName::Index(_) => Some(ObjectKind::Index),
        ObjectName::Manifest(_) => Some(ObjectKind::Manifest),
        ObjectName::Tombstone(_) => Some(ObjectKind::Tombstone),
        ObjectName::Tmp(_) => Some(ObjectKind::Tmp),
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

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.faults.begin(Op::SyncPublished(*name))?;
        self.inner.sync_published(name)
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
        self.inner.list(kind)
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        self.faults.begin(Op::Len(*name))?;
        self.inner.len(name)
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        self.faults.begin(Op::Remove(*name))?;
        self.inner.remove(name)?;
        self.faults.state().files.remove(name);
        Ok(())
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

struct FaultTmpFile {
    inner: Box<dyn TmpFile>,
    id: ObjectId,
    faults: Faults,
}

impl Write for FaultTmpFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.faults.begin(Op::Write(self.id, buf.len()))?;
        let name = ObjectName::Tmp(self.id);
        let fitting = self.faults.fitting(name, buf)?;
        let written = self.inner.write(&buf[..fitting])?;
        self.faults.wrote(name, &buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl TmpFile for FaultTmpFile {
    fn sync(&mut self) -> io::Result<()> {
        self.faults.begin(Op::Sync(self.id))?;
        self.inner.sync()?;
        self.faults.flushed(ObjectName::Tmp(self.id));
        Ok(())
    }
}

struct FaultReadFile {
    inner: Box<dyn ReadFile>,
    name: ObjectName,
    faults: Faults,
}

impl ReadFile for FaultReadFile {
    fn size(&self) -> io::Result<u64> {
        self.faults.begin(Op::Size(self.name))?;
        self.inner.size()
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.faults.begin(Op::Read(self.name))?;
        let mut state = self.faults.state();
        state
            .reads
            .push((self.name, offset, offset + buf.len() as u64));
        if state.unreadable == Some(self.name) {
            return Err(io::Error::other("injected fault: unreadable file"));
        }
        self.inner.read_exact_at(offset, buf)
    }
}

struct FaultLock {
    inner: Box<dyn LockHandle>,
    faults: Faults,
}

impl LockHandle for FaultLock {
    fn confirm(&mut self) -> io::Result<()> {
        self.faults.begin(Op::Confirm)?;
        if self.faults.state().confirm_fails {
            return Err(io::Error::other("injected fault: lock lost"));
        }
        self.inner.confirm()
    }
}
