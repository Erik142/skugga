//! The way to a disk that may be written.

use std::io::{self, ErrorKind};

use crate::collect::{Deadline, Disk, collect};
use crate::decide::{Grant, decide};
use crate::facts::NoAnswer;
use crate::refused::{GuardRefused, Query, Reason};

/// Why a disk was not authorised. It was not changed, and never opened for writing.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid argument: disk {disk} does not exist")]
    InvalidArgument { disk: u32 },
    #[error("opening disk {disk} needs administrator rights")]
    Target { disk: u32, source: io::Error },
    #[error(transparent)]
    GuardRefused(#[from] GuardRefused),
}

/// Examines a disk and decides whether it may be written. Takes at most five seconds.
///
/// Where the running Windows and the repository are is not found out yet, so no disk passes.
#[cfg(windows)]
pub fn authorize(disk: u32) -> Result<Grant, Error> {
    authorize_opened(disk, move || crate::windows::OpenDisk::new(disk))
}

/// `open` must not ask for write access.
fn authorize_opened<D: Disk>(
    disk: u32,
    open: impl FnOnce() -> io::Result<D> + Send + 'static,
) -> Result<Grant, Error> {
    let deadline = Deadline::start();
    let opened = match deadline.ask(open) {
        Some(Ok(opened)) => opened,
        Some(Err(error)) if error.kind() == ErrorKind::NotFound => {
            return Err(Error::InvalidArgument { disk });
        }
        Some(Err(source)) if source.kind() == ErrorKind::PermissionDenied => {
            return Err(Error::Target { disk, source });
        }
        // It is not known which disk has the number.
        Some(Err(_)) | None => {
            let (query, why) = (Query::DiskNumber, NoAnswer::Failed);
            let reason = Reason::Unanswered { query, why };
            return Err(GuardRefused { disk, reason }.into());
        }
    };
    Ok(decide(&collect(opened, disk, &deadline))?)
}

#[cfg(test)]
mod tests;
