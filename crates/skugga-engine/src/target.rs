//! Where a restore writes.

use std::io;
use std::path::Path;

use crate::Error;

/// The disk that is to be restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskGeometry {
    /// In bytes.
    pub len: u64,
    /// Bytes per logical sector.
    pub sector_size: u32,
}

/// A disk or an image of one that is written from scratch: prepare, write, then flush. It can hold
/// anything that was there before, so nothing may be assumed to read as zeros.
pub trait BlockTarget {
    /// Fails if the target belongs to the repository in this directory. Changes nothing.
    fn expect_outside(&self, repository: &Path) -> Result<(), Error>;

    /// Called once all that can take long was checked, and before the last checks. Keeps the system
    /// from using the target, without changing its content. After an error, nothing changed.
    fn reserve(&mut self) -> Result<(), Error> {
        Ok(())
    }

    /// Undoes [`Self::reserve`]. Called if the restore ends after it because of `error`, and the
    /// target was not changed. Returns the error to report.
    fn release(&mut self, error: Error) -> Error {
        error
    }

    /// Checks that the disk fits, then removes the old content or creates the target. After an
    /// error other than [`Error::IncompleteTarget`], the target is as it was.
    fn prepare(&mut self, disk: DiskGeometry) -> Result<(), Error>;

    /// Writes all bytes from `offset`. After an error, any part of them can have been written.
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()>;

    /// Makes `len` bytes from `offset` read as zeros. After an error, any part of them can.
    fn write_zeros(&mut self, offset: u64, len: u64) -> io::Result<()>;

    /// Returns when everything written so far would survive a power failure. Fails if others were
    /// seen to change the target.
    fn flush(&mut self) -> io::Result<()>;
}
