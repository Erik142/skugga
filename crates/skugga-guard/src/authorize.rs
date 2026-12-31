//! The way to a disk that may be written.

use std::io::{self, ErrorKind};

use crate::collect::{Deadline, Disk, collect};
use crate::decide::{Grant, decide};
use crate::facts::{Answer, NoAnswer};
use crate::places::{Computer, find};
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
/// Nothing finds the repository yet, so no disk passes.
#[cfg(windows)]
pub fn authorize(disk: u32) -> Result<Grant, Error> {
    let open = move || crate::windows::OpenDisk::new(disk);
    let others = Err(NoAnswer::Missing);
    decide_about(disk, open, crate::windows::ThisComputer, others)
}

/// Like [`authorize`], for a change that uses no repository and no source. Success is no access
/// to the disk.
#[cfg(windows)]
pub fn check(disk: u32) -> Result<(), Error> {
    let open = move || crate::windows::OpenDisk::new(disk);
    let others = Ok(Vec::new());
    decide_about(disk, open, crate::windows::ThisComputer, others).map(drop)
}

/// `open` must not ask for write access. `others` are the disks of the repository and of the
/// source, and empty only if the operation has neither.
fn decide_about<D: Disk>(
    disk: u32,
    open: impl FnOnce() -> io::Result<D> + Send + 'static,
    computer: impl Computer,
    others: Answer<Vec<u32>>,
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
    let mut facts = collect(opened, disk, &deadline);
    // Last, so that a query about the disk that used up the time is named first.
    facts.places = find(computer, others, &deadline);
    Ok(decide(&facts)?)
}

#[cfg(test)]
mod tests;
