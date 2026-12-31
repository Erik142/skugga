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
    #[error("opening disk {disk} needs administrator rights")]
    Target { disk: u32, source: io::Error },
    #[error(transparent)]
    GuardRefused(#[from] GuardRefused),
    /// The disk had passed, and was not changed.
    #[error("opening disk {disk} for writing failed")]
    OpenForWriting { disk: u32, source: io::Error },
    #[error("taking disk {disk} offline failed")]
    Offline { disk: u32, source: io::Error },
    /// `offset` is where the write started. A part of it may be on the disk.
    #[error("writing to disk {disk} at offset {offset} failed")]
    Write {
        disk: u32,
        offset: u64,
        source: io::Error,
    },
}

/// What needs write access. Everything that a disk is asked goes to the same open handle.
pub(crate) trait WritableDisk: Disk {
    fn take_offline(&self) -> io::Result<()>;
    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()>;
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
    /// From then on the identity can differ, because the disk GUID is a part of the content.
    written: bool,
}

impl AuthorisedDisk {
    pub const fn number(&self) -> u32 {
        self.grant.disk()
    }

    /// The disk that was examined.
    pub const fn identity(&self) -> &Identity {
        self.grant.identity()
    }

    /// Windows then uses no volume of the disk any more, also after a restart. Refuses a disk
    /// whose identity has changed.
    pub fn take_offline(&mut self) -> Result<(), Error> {
        self.expect_unchanged()?;
        let disk = self.number();
        let offline = self.disk.take_offline();
        offline.map_err(|source| Error::Offline { disk, source })
    }

    /// Writes whole sectors, which `offset` and `data` must consist of. Until a write has
    /// succeeded, refuses a disk whose identity has changed.
    pub fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), Error> {
        if !self.written {
            self.expect_unchanged()?;
        }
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
/// The disk is opened for writing only after it has passed, and then examined once more.
#[cfg(windows)]
pub fn authorize(disk: u32, operation: &Operation) -> Result<AuthorisedDisk, Error> {
    let decision = Decision::new(disk, ThisComputer, Some(operation));
    let open = move || OpenDisk::new(disk);
    decision.authorise(open, move || OpenDisk::for_writing(disk))
}

/// Like [`authorize`], for a change that uses no repository and no source. Success is no access
/// to the disk, which is never opened for writing.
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
    ) -> Result<AuthorisedDisk, Error> {
        let (_, examined) = self.examine(self.open(open)?)?;
        let (disk, grant) = self.examine(self.open_for_writing(open_for_writing)?)?;
        // Another disk can have got the number meanwhile.
        if grant != examined {
            return Err(self.refuse(Reason::IdentityChanged));
        }
        Ok(AuthorisedDisk {
            disk,
            grant,
            written: false,
        })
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
        let refuse = |why| {
            let query = Query::DiskNumber;
            self.refuse(Reason::Unanswered { query, why })
        };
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
