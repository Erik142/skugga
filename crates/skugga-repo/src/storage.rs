//! The file operations a repository needs.
//!
//! [`Storage`] is the boundary between the commit protocol and the outside world. It is
//! implemented by [`LocalStorage`] and, in tests, by wrappers that inject faults. Methods
//! return [`io::Error`]; `ErrorKind::StorageFull` and `ErrorKind::NotFound` keep their meaning.

mod local;

use std::fmt;
use std::io;
use std::time::SystemTime;

use skugga_format::header::ObjectId;

pub use local::{DirectoryFlush, FlushError, LocalStorage, SystemFlush, VolumeKind};

/// Accepts that a leftover in `tmp/` stays because somebody holds it open or may not remove it.
/// Its name is random, so it is in nobody's way.
fn leave_if_held(removed: io::Result<()>) -> io::Result<()> {
    /// `ERROR_SHARING_VIOLATION` on Windows.
    const SHARING_VIOLATION: i32 = 32;
    removed.or_else(|error| {
        let is_held = matches!(
            error.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
        ) || cfg!(windows) && error.raw_os_error() == Some(SHARING_VIOLATION);
        if is_held { Ok(()) } else { Err(error) }
    })
}

/// A kind of file that a repository can hold many of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Pack,
    Index,
    Manifest,
    Tombstone,
    /// Unpublished files, left over if a writer was interrupted.
    Tmp,
}

/// The name of a repository file. Names are built from ids, never from paths in file content.
///
/// The text form is the path relative to the repository, with `/` as separator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectName {
    Config,
    Pack(ObjectId),
    Index(ObjectId),
    Manifest(ObjectId),
    Tombstone(ObjectId),
    Tmp(ObjectId),
}

impl fmt::Display for ObjectName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config => write!(f, "repo.cfg"),
            Self::Pack(id) => write!(f, "packs/{:02x}/{id}.pack", id.as_bytes()[0]),
            Self::Index(id) => write!(f, "index/{id}.idx"),
            Self::Manifest(id) => write!(f, "manifests/{id}.man"),
            Self::Tombstone(id) => write!(f, "tombstones/{id}.tomb"),
            Self::Tmp(id) => write!(f, "tmp/{id}"),
        }
    }
}

/// A file found by [`Storage::list`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListedObject {
    pub name: ObjectName,
    pub len: u64,
}

/// One of the two repository locks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockName {
    Writer,
    Readers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    Shared,
    Exclusive,
}

/// Where a repository keeps its files.
///
/// Missing directories inside the repository are not an error: listing them gives nothing,
/// writing creates them. If the repository directory itself is missing, every method fails.
///
/// A link in place of a directory inside the repository can lead into another one. Methods that
/// list, publish, remove or flush names must refuse it with `ErrorKind::NotADirectory`. Reading
/// a file may follow it.
pub trait Storage: fmt::Debug + Send + Sync {
    /// Called when a write session, forget, prune or retiring damaged packs has taken the writer
    /// lock. Storage that limits how long one such operation waits for blocked files starts anew.
    fn start_operation(&self) {}

    /// Creates `tmp/<id>` for writing. Fails if it exists.
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>>;

    /// Renames `tmp/<tmp>` to its final name. Fails with `ErrorKind::AlreadyExists`, changing
    /// nothing, if that name is taken.
    ///
    /// The caller holds the exclusive writer lock, without which a name taken at the same
    /// moment could be replaced, and has flushed and dropped the [`TmpFile`].
    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()>;

    /// Flushes a published file, so that its new name reaches stable storage. This is for a
    /// config or manifest, whose appearance commits something. It is separate from
    /// [`publish`](Self::publish) because the file is in place even if this fails.
    fn sync_published(&self, name: &ObjectName) -> io::Result<()>;

    /// Makes the names of published and of removed files durable, by flushing each directory
    /// above them, up to and including the repository directory, which is the last one. Until
    /// then, a crash can undo a publication and keep a later removal.
    ///
    /// Succeeds if the file system does not offer that; see
    /// [`lacks_durable_names`](Self::lacks_durable_names).
    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()>;

    /// Whether the name of some file could not be made durable since this storage was opened,
    /// because the file system does not offer it, so that a power cut can undo what was done.
    ///
    /// The default says no.
    fn lacks_durable_names(&self) -> bool {
        false
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>>;

    /// Lists the files of one kind in no particular order, ignoring names that do not match
    /// the format's pattern for that kind.
    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>>;

    /// Lists what has the name of a file of this kind but is something else, such as a link or a
    /// directory. [`list`](Self::list) leaves it out, so what it stands for would go unnoticed.
    ///
    /// The default says that there is none. Storage that can hold such entries must find them.
    fn list_irregular(&self, _: ObjectKind) -> io::Result<Vec<ObjectName>> {
        Ok(Vec::new())
    }

    /// Whether what has the name of this file is something else, such as a link. Also finds one behind
    /// a linked directory, which [`list_irregular`](Self::list_irregular) refuses. Nothing that is
    /// absent is.
    ///
    /// The default says no. Storage that can hold such entries must find them.
    fn is_irregular(&self, _: &ObjectName) -> io::Result<bool> {
        Ok(false)
    }

    /// Whether the directory of the manifests is there. It is created with the first one and
    /// stays, so its absence beside packs means that backups were lost, or that the first one
    /// never finished.
    ///
    /// The default says that it is.
    fn has_manifest_directory(&self) -> io::Result<bool> {
        Ok(true)
    }

    /// The length of a file in bytes.
    fn len(&self, name: &ObjectName) -> io::Result<u64>;

    /// When a file was last written, by the clock of the storage. Publishing it does not count.
    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime>;

    fn remove(&self, name: &ObjectName) -> io::Result<()>;

    /// Removes all files in `tmp/`. The caller holds the exclusive writer lock.
    ///
    /// The default removes those that [`list`](Self::list) finds. Storage in which `tmp/` can
    /// also hold files with other names must remove them as well.
    fn clear_tmp(&self) -> io::Result<()> {
        let files = self.list(ObjectKind::Tmp)?;
        let mut files = files.iter();
        files.try_for_each(|file| leave_if_held(self.remove(&file.name)))
    }

    /// Takes a lock without waiting. Returns `None` if another holder prevents it.
    ///
    /// A shared lock needs no write access if the lock file exists. If it does not exist and the
    /// file system is read-only, the returned handle stands for no lock. Taking the writer lock
    /// therefore also creates the file of the readers lock, so that what was written can be read
    /// by those who may not write.
    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>>;
}

/// An unpublished file being written.
pub trait TmpFile: io::Write + Send {
    /// Flushes everything written so far to stable storage.
    fn sync(&mut self) -> io::Result<()>;
}

/// A file opened for reading.
pub trait ReadFile: Send {
    /// The length of the file in bytes.
    fn size(&self) -> io::Result<u64>;

    /// Fills `buf` from `offset`; fails if the file ends before that.
    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
}

/// A held lock, released on drop.
pub trait LockHandle: Send {
    /// Writes to the lock file and flushes it. An error means the lock may be lost, for
    /// example because the connection to the server was interrupted. Needs an exclusive lock.
    fn confirm(&mut self) -> io::Result<()>;

    /// Asks the server for a property of the open lock file, and writes nothing. An error means
    /// the same as for [`confirm`](Self::confirm). Succeeds for a handle that stands for no lock,
    /// because nothing can be lost then.
    fn check(&self) -> io::Result<()>;

    /// When the lock file was last written, by the clock of the storage. Right after
    /// [`confirm`](Self::confirm), this is the time there.
    fn modified(&self) -> io::Result<SystemTime>;
}
