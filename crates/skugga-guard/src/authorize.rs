//! The only way to a disk that may be written.

use std::fmt;
use std::io::{self, ErrorKind};
use std::sync::Arc;

use crate::collect::{Deadline, Disk, collect};
use crate::decide::{Grant, decide};
use crate::facts::{Identity, NoAnswer};
use crate::places::{Computer, Operation, find};
use crate::refused::{GuardRefused, Query, Reason};
#[cfg(windows)]
use crate::windows::{OpenDisk, ThisComputer};

/// Why a disk was not authorised, or not changed afterwards.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid argument: disk {disk} does not exist")]
    InvalidArgument { disk: u32 },
    /// An invalid argument too. The disk was not opened.
    #[error("invalid argument: another restore uses disk {disk}")]
    InUse { disk: u32 },
    #[error("opening disk {disk} needs administrator rights")]
    Target { disk: u32, source: io::Error },
    #[error(transparent)]
    GuardRefused(#[from] GuardRefused),
    /// The disk had passed, and was not changed.
    #[error("opening disk {disk} for writing failed")]
    OpenForWriting { disk: u32, source: io::Error },
    #[error("taking disk {disk} offline failed")]
    Offline { disk: u32, source: io::Error },
    #[error("bringing disk {disk} online failed")]
    Online { disk: u32, source: io::Error },
    /// Its content may be incomplete, and Windows would use it.
    #[error("disk {disk} stays offline, because a write to it was attempted")]
    StaysOffline { disk: u32 },
    /// `offset` is where the read started.
    #[error("reading from disk {disk} at offset {offset} failed")]
    Read {
        disk: u32,
        offset: u64,
        source: io::Error,
    },
    /// `offset` is where the write started. A part of it may be on the disk.
    #[error("writing to disk {disk} at offset {offset} failed")]
    Write {
        disk: u32,
        offset: u64,
        source: io::Error,
    },
    /// Anything that was written since the last flush may be lost.
    #[error("flushing disk {disk} failed")]
    Flush { disk: u32, source: io::Error },
    #[error("rereading the partition table of disk {disk} failed")]
    RereadTable { disk: u32, source: io::Error },
}

/// What is done with an authorised disk. Everything that a disk is asked goes to the same open
/// handle.
pub(crate) trait WritableDisk: Disk {
    fn is_online(&self) -> io::Result<bool>;
    fn take_offline(&self) -> io::Result<()>;
    fn bring_online(&self) -> io::Result<()>;
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()>;
    fn flush(&self) -> io::Result<()>;
    fn reread_table(&self) -> io::Result<()>;
}

/// The computer on which one restore at a time has a disk.
pub(crate) trait DiskLocks: Computer {
    /// Until the lock is dropped or the process ends, no other process gets one for this number.
    /// `None` if there is one already. Does not wait, and does not touch the disk.
    fn lock(&self, disk: u32) -> io::Result<Option<Box<dyn Send + Sync>>>;
}

/// A disk that may be written. Only [`authorize`] makes one:
///
/// ```compile_fail,E0451
/// fn forge(other: skugga_guard::AuthorisedDisk) -> skugga_guard::AuthorisedDisk {
///     skugga_guard::AuthorisedDisk { written: true, ..other }
/// }
/// ```
///
/// There is one for each decision, and it gives its handle to nobody:
///
/// ```compile_fail,E0277
/// fn copy<T: Clone>() {}
/// copy::<skugga_guard::AuthorisedDisk>();
/// ```
pub struct AuthorisedDisk {
    disk: Arc<dyn WritableDisk>,
    grant: Grant,
    was_online: bool,
    /// Whether the content can have changed.
    write_attempted: bool,
    /// From then on the identity can differ, because the disk GUID is a part of the content.
    written: bool,
    /// The last field, so that the disk is closed before another restore can have it.
    _lock: Box<dyn Send + Sync>,
}

impl AuthorisedDisk {
    pub const fn number(&self) -> u32 {
        self.grant.disk()
    }

    /// The disk that was examined.
    pub const fn identity(&self) -> &Identity {
        self.grant.identity()
    }

    /// As the disk states it. `None` if it does not.
    pub fn model(&self) -> Option<&str> {
        self.grant.model()
    }

    /// Whether the disk was online when it was authorised.
    pub const fn was_online(&self) -> bool {
        self.was_online
    }

    /// Windows then uses no volume of the disk any more, also after a restart. Refuses a disk
    /// whose identity has changed. After [`Error::Offline`], the disk can be offline.
    pub fn take_offline(&mut self) -> Result<(), Error> {
        self.expect_unchanged()?;
        let disk = self.number();
        let offline = self.disk.take_offline();
        offline.map_err(|source| Error::Offline { disk, source })
    }

    /// Windows then uses the volumes of the disk again. Refuses a disk whose identity has changed,
    /// and after any attempt to write, even one that failed.
    pub fn bring_online(&mut self) -> Result<(), Error> {
        let disk = self.number();
        if self.write_attempted {
            return Err(Error::StaysOffline { disk });
        }
        self.expect_unchanged()?;
        let online = self.disk.bring_online();
        online.map_err(|source| Error::Online { disk, source })
    }

    /// Reads whole sectors, which `offset` and `buf` must consist of, from the disk itself and not
    /// from a cache of Windows.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), Error> {
        let disk = self.number();
        let read = self.disk.read_at(offset, buf);
        read.map_err(|source| Error::Read {
            disk,
            offset,
            source,
        })
    }

    /// Writes whole sectors, which `offset` and `data` must consist of. Until a write has
    /// succeeded, refuses a disk whose identity has changed.
    pub fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), Error> {
        if !self.written {
            self.expect_unchanged()?;
        }
        self.write_attempted = true;
        let disk = self.number();
        let written = self.disk.write_at(offset, data);
        written.map_err(|source| Error::Write {
            disk,
            offset,
            source,
        })?;
        self.written = true;
        Ok(())
    }

    /// Waits until the disk has stored everything that was written.
    pub fn flush(&self) -> Result<(), Error> {
        let disk = self.number();
        let flushed = self.disk.flush();
        flushed.map_err(|source| Error::Flush { disk, source })
    }

    /// Makes Windows forget the partition table that it read before this one was written. Changes
    /// nothing on the disk.
    pub fn reread_table(&self) -> Result<(), Error> {
        let disk = self.number();
        let reread = self.disk.reread_table();
        reread.map_err(|source| Error::RereadTable { disk, source })
    }

    /// Takes at most five seconds.
    fn expect_unchanged(&self) -> Result<(), Error> {
        let facts = collect(&self.disk, self.number(), &Deadline::start());
        Ok(self.grant.expect_same(&facts.disk)?)
    }
}

/// Without the handle.
impl fmt::Debug for AuthorisedDisk {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        let mut fields = formatter.debug_struct("AuthorisedDisk");
        fields.field("grant", &self.grant).finish_non_exhaustive()
    }
}

/// Examines a disk and decides whether this operation may write it. Takes at most five seconds.
/// The disk is opened for writing only after it has passed, and then examined once more. Refuses a
/// disk at once that is authorised already, here or in another process.
#[cfg(windows)]
pub fn authorize(disk: u32, operation: &Operation) -> Result<AuthorisedDisk, Error> {
    let decision = Decision::new(disk, ThisComputer, Some(operation));
    let open = move || OpenDisk::new(disk);
    decision.authorise(open, move || OpenDisk::for_writing(disk))
}

/// Like [`authorize`], for a change that uses no repository and no source. Success is no access
/// to the disk, which is never opened for writing. Does not ask whether a restore uses it.
#[cfg(windows)]
pub fn check(disk: u32) -> Result<(), Error> {
    let decision = Decision::new(disk, ThisComputer, None);
    let opened = decision.open(move || OpenDisk::new(disk))?;
    decision.examine(opened).map(drop)
}

/// The way to one decision, which must be made in time.
struct Decision<'a, C> {
    disk: u32,
    computer: C,
    /// Without one, no repository and no source is protected.
    operation: Option<&'a Operation>,
    deadline: Deadline,
}

impl<'a, C: Computer + Clone> Decision<'a, C> {
    fn new(disk: u32, computer: C, operation: Option<&'a Operation>) -> Self {
        Self {
            disk,
            computer,
            operation,
            deadline: Deadline::start(),
        }
    }

    /// `open` must not ask for write access. `open_for_writing` is not called before the disk has
    /// passed, and then everything is decided again on the handle that it returns.
    fn authorise<D: Disk, W: WritableDisk>(
        &self,
        open: impl FnOnce() -> io::Result<D> + Send + 'static,
        open_for_writing: impl FnOnce() -> io::Result<W> + Send + 'static,
    ) -> Result<AuthorisedDisk, Error>
    where
        C: DiskLocks,
    {
        let lock = self.lock()?;
        let (_, examined) = self.examine(self.open(open)?)?;
        let (disk, grant) = self.examine(self.open_for_writing(open_for_writing)?)?;
        // Another disk can have got the number meanwhile.
        if grant != examined {
            return Err(self.refuse(Reason::IdentityChanged));
        }
        let was_online = self.deadline.query(&disk, W::is_online);
        let was_online = was_online.map_err(|why| self.unanswered(Query::Online, why))?;
        Ok(AuthorisedDisk {
            disk,
            grant,
            was_online,
            write_attempted: false,
            written: false,
            _lock: lock,
        })
    }

    fn lock(&self) -> Result<Box<dyn Send + Sync>, Error>
    where
        C: DiskLocks,
    {
        let disk = self.disk;
        let lock = self.computer.lock(disk);
        let lock = lock.map_err(|error| self.unanswered(Query::InUse, NoAnswer::from(&error)))?;
        lock.ok_or(Error::InUse { disk })
    }

    fn examine<D: Disk>(&self, disk: D) -> Result<(Arc<D>, Grant), Error> {
        let disk = Arc::new(disk);
        let mut facts = collect(&disk, self.disk, &self.deadline);
        // Last, so that a query about the disk that used up the time is named first.
        facts.places = find(self.computer.clone(), self.operation, &self.deadline);
        Ok((disk, decide(&facts)?))
    }

    fn open<D: Disk>(
        &self,
        open: impl FnOnce() -> io::Result<D> + Send + 'static,
    ) -> Result<D, Error> {
        // It is not known which disk has the number.
        let refuse = |why| self.unanswered(Query::DiskNumber, why);
        let opened = self.deadline.ask(open).map_err(refuse)?;
        opened.map_err(|source| {
            let known = known_failure(self.disk, source);
            known.unwrap_or_else(|source| refuse(NoAnswer::from(&source)))
        })
    }

    fn open_for_writing<W: WritableDisk>(
        &self,
        open: impl FnOnce() -> io::Result<W> + Send + 'static,
    ) -> Result<W, Error> {
        let disk = self.disk;
        let no_answer = |why| Err(io::Error::other(why));
        let opened = self.deadline.ask(open).unwrap_or_else(no_answer);
        opened.map_err(|source| {
            let known = known_failure(disk, source);
            known.unwrap_or_else(|source| Error::OpenForWriting { disk, source })
        })
    }

    fn unanswered(&self, query: Query, why: NoAnswer) -> Error {
        self.refuse(Reason::Unanswered { query, why })
    }

    fn refuse(&self, reason: Reason) -> Error {
        let disk = self.disk;
        GuardRefused { disk, reason }.into()
    }
}

/// What a failure to open the disk says about it, in whatever way it was opened. Returns any other
/// failure as it is.
fn known_failure(disk: u32, source: io::Error) -> Result<Error, io::Error> {
    match source.kind() {
        ErrorKind::NotFound => Ok(Error::InvalidArgument { disk }),
        ErrorKind::PermissionDenied => Ok(Error::Target { disk, source }),
        _ => Err(source),
    }
}

#[cfg(test)]
mod tests;
