//! Where a restore writes.

use std::io;

use crate::Error;

/// A disk or an image of one that is written from scratch: discard, set the length, then write
/// and flush.
pub trait BlockTarget {
    /// Removes the old content, or creates the target if it does not exist. After an error other
    /// than [`Error::IncompleteTarget`], the target is as it was.
    fn discard(&mut self) -> Result<(), Error>;

    /// Sets the size in bytes of the discarded target. All bytes that are not written afterwards
    /// read as zeros.
    fn set_len(&mut self, len: u64) -> io::Result<()>;

    /// Writes all bytes from `offset`. After an error, any part of them can have been written.
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()>;

    /// Returns when everything written so far would survive a power failure. Fails if others were
    /// seen to change the target.
    fn flush(&mut self) -> io::Result<()>;
}
