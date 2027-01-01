//! Disks to restore to. A disk has no empty state, so the order of the writes makes sure that an
//! interrupted restore leaves nothing that looks complete.

use std::io;
use std::ops::Range;
use std::path::Path;

use crate::Error;
use crate::error::TargetOp;
use crate::target::{BlockTarget, DiskGeometry};

/// How much is erased at each end of a disk, and of a partition without content. The ends of a
/// disk hold the partition tables, whatever wrote them.
const END_LEN: u64 = 1 << 20;

/// The first and the last MiB of `range`, or all of it if it is not longer than both together.
/// A part can be empty.
pub(crate) fn ends_of(range: Range<u64>) -> [Range<u64>; 2] {
    let first = range.start..range.end.min(range.start.saturating_add(END_LEN));
    let last = first.end.max(range.end.saturating_sub(END_LEN))..range.end;
    [first, last]
}

/// A disk that may be written. Whoever makes one has found out that it holds neither the
/// repository nor anything else that must be kept, and keeps others from restoring to it.
pub trait TargetDisk {
    /// What was found before anything was changed.
    fn describe(&self) -> TargetDescription;

    /// The system then uses no volume of the disk any more. After [`DiskError::Refused`], the disk is
    /// as it was. After [`DiskError::Failed`], it can be offline.
    fn take_offline(&mut self) -> Result<(), DiskError>;

    /// Lets the system use the volumes again. Called only if nothing was written. Succeeds if the
    /// disk is online already.
    fn bring_online(&mut self) -> Result<(), DiskError>;

    /// Fills `buf` from `offset` with what the disk itself holds, not a cache. Both consist of
    /// whole sectors, as in [`Self::write_at`].
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;

    /// Writes whole sectors. After [`DiskError::Failed`], any part of them can have been written.
    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<(), DiskError>;

    /// Returns when everything written so far would survive a power failure.
    fn flush(&mut self) -> io::Result<()>;
}

/// What the system says about a disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetDescription {
    pub number: u32,
    /// Untrusted text, like the serial number. Empty if the disk does not state it.
    pub model: String,
    pub serial_number: Option<String>,
    /// In bytes.
    pub len: u64,
    /// Bytes per logical sector.
    pub sector_size: u32,
    pub was_online: bool,
}

/// Why a disk was not changed as it should have been.
#[derive(Debug, thiserror::Error)]
pub enum DiskError {
    /// It may not be changed, for example because another disk has its number now. Nothing was.
    #[error("{reason}")]
    Refused { reason: String },
    #[error(transparent)]
    Failed(#[from] io::Error),
}

impl From<DiskError> for io::Error {
    fn from(error: DiskError) -> Self {
        match error {
            DiskError::Refused { .. } => Self::other(error),
            DiskError::Failed(source) => source,
        }
    }
}

/// Writes a backup to a disk in the phases of `docs/architecture.md` section 4.
pub(crate) struct DiskTarget<D> {
    disk: D,
    description: TargetDescription,
    /// As many as are written at once.
    zeros: Vec<u8>,
    zeros_written: u64,
    is_read_back: bool,
}

impl<D: TargetDisk> DiskTarget<D> {
    /// Refuses a disk that differs from `source`, the original disk. Changes nothing.
    pub(crate) fn new(disk: D, source: DiskGeometry, is_read_back: bool) -> Result<Self, Error> {
        let description = disk.describe();
        expect_same_geometry(&description, source)?;
        Ok(Self {
            disk,
            description,
            zeros: vec![0; END_LEN as usize],
            zeros_written: 0,
            is_read_back,
        })
    }

    pub(crate) const fn description(&self) -> &TargetDescription {
        &self.description
    }

    /// Reads whole sectors before the disk is changed.
    pub(crate) fn examine(&self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        let mut bytes = vec![0; (range.end - range.start) as usize];
        let read = self.disk.read_at(range.start, &mut bytes);
        read.map_err(Error::target(TargetOp::Examine))?;
        Ok(bytes)
    }

    /// Bytes written by [`BlockTarget::write_zeros`].
    pub(crate) const fn zeros_written(&self) -> u64 {
        self.zeros_written
    }

    fn failed(&self, op: TargetOp, error: DiskError) -> Error {
        match error {
            DiskError::Refused { reason } => Error::GuardRefused {
                disk: self.description.number,
                reason,
            },
            DiskError::Failed(source) => Error::Target { op, source },
        }
    }

    /// Both ends of the disk, or all of it if it is smaller.
    fn table_areas(&self) -> [Range<u64>; 2] {
        ends_of(0..self.description.len)
    }

    /// Erases one range, which is not longer than a table area.
    fn erase(&mut self, range: Range<u64>) -> Result<(), Error> {
        let offset = range.start;
        let zeros = &self.zeros[..(range.end - offset) as usize];
        let erased = self.disk.write_at(offset, zeros);
        erased
            .map_err(io::Error::from)
            .map_err(Error::target(TargetOp::Erase { offset }))
    }

    /// Erases the table areas without the headers at the start.
    fn erase_rest(&mut self, headers: u64) -> Result<(), Error> {
        let [first, last] = self.table_areas();
        for range in [headers..first.end, last]
            .into_iter()
            .filter(|it| !it.is_empty())
        {
            self.erase(range)?;
        }
        self.disk.flush().map_err(Error::target(TargetOp::Flush))
    }
}

impl<D: TargetDisk> BlockTarget for DiskTarget<D> {
    /// Whoever authorised the disk has made sure of that.
    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }

    fn reserve(&mut self) -> Result<bool, Error> {
        self.disk.take_offline().map_err(|error| {
            let may_be_offline = matches!(error, DiskError::Failed(_));
            let error = self.failed(TargetOp::TakeOffline, error);
            match may_be_offline {
                true => self.release(error),
                false => error,
            }
        })?;
        // Links can lead from the repository to a volume of the disk.
        Ok(true)
    }

    fn release(&mut self, error: Error) -> Error {
        if !self.description.was_online || self.disk.bring_online().is_ok() {
            return error;
        }
        Error::LeftOffline {
            source: Box::new(error),
        }
    }

    /// Removes all partition tables. That the disk fits is known since [`DiskTarget::new`].
    fn prepare(&mut self, _: DiskGeometry) -> Result<(), Error> {
        // Sectors 0 and 1, without which nothing takes the disk for a complete one. A valid backup
        // has more than these.
        let headers = 2 * u64::from(self.description.sector_size);
        let first_write = self.disk.write_at(0, &self.zeros[..headers as usize]);
        first_write.map_err(
            |error| match self.failed(TargetOp::Erase { offset: 0 }, error) {
                refused @ Error::GuardRefused { .. } => refused,
                failed => failed.incomplete(),
            },
        )?;
        self.erase_rest(headers).map_err(Error::incomplete)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        Ok(self.disk.write_at(offset, bytes)?)
    }

    fn write_zeros(&mut self, offset: u64, len: u64) -> io::Result<()> {
        let end = offset + len;
        for start in (offset..end).step_by(self.zeros.len()) {
            let len = (end - start).min(self.zeros.len() as u64);
            self.disk.write_at(start, &self.zeros[..len as usize])?;
            self.zeros_written += len;
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.disk.flush()
    }

    fn keeps_old_content(&self) -> bool {
        true
    }

    fn erased_to_read_back(&self) -> Option<Vec<Range<u64>>> {
        self.is_read_back.then(|| self.table_areas().into())
    }

    fn read_back(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.disk.read_at(offset, buf)
    }
}

/// The partition tables of another disk would not fit.
fn expect_same_geometry(disk: &TargetDescription, source: DiskGeometry) -> Result<(), Error> {
    let detail = if disk.sector_size != source.sector_size {
        let (found, expected) = (disk.sector_size, source.sector_size);
        format!("the disk has sectors of {found} bytes, but that of the backup of {expected}")
    } else if disk.len != source.len {
        let (found, expected) = (disk.len, source.len);
        format!("the disk has {found} bytes, but that of the backup {expected}")
    } else {
        return Ok(());
    };
    Err(Error::InvalidArgument {
        detail: detail.into(),
    })
}
