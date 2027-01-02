//! Where a restore writes.

use std::io;
use std::ops::Range;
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
    /// from using the target, without changing its content. After an error other than
    /// [`Error::LeftOffline`], the target is as it was.
    ///
    /// Returns whether the packs are to be looked for again before the target is changed, because it
    /// cannot be undone. That notices packs that are gone by then. It does not show that none is on
    /// the target, because the system can still answer for the files there for a while.
    fn reserve(&mut self) -> Result<bool, Error> {
        Ok(false)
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

    /// Whether the target still holds its old content where the restore does not write. Then the
    /// ends of each partition without content are filled with zeros, so that no old file system is
    /// found there.
    fn keeps_old_content(&self) -> bool {
        false
    }

    /// If what is written is to be read back before the partition tables are written: the ranges
    /// that [`Self::prepare`] filled with zeros. `None` if that is not asked for.
    fn erased_to_read_back(&self) -> Option<Vec<Range<u64>>> {
        None
    }

    /// Fills `buf` with what the target holds from `offset`, as stored and not as cached. Called
    /// only if [`Self::erased_to_read_back`] returns ranges.
    fn read_back(&self, _offset: u64, _buf: &mut [u8]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
