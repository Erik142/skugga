//! Used clusters from `$Bitmap`.

use std::ops::Range;

use crate::Error;
use crate::ntfs::boot::{Geometry, NtfsBoot};
use crate::ntfs::record::FileRecord;
use crate::ntfs::runlist::RunList;
use crate::source::{BlockSource, read_range};

/// Number of `$Bitmap` in `$MFT`.
const BITMAP_RECORD: u64 = 6;

/// Why [`UsedClusters::read`] has no result.
pub(crate) enum Failure {
    /// The volume cannot be trusted, so all of it counts as used.
    Doubt(&'static str),
    Read(Error),
}

impl From<&'static str> for Failure {
    fn from(reason: &'static str) -> Self {
        Self::Doubt(reason)
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Read(error)
    }
}

/// The used clusters of an NTFS volume. They stay in the source and are read when asked for,
/// because `$Bitmap` can be larger than the memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsedClusters {
    partition_len: u64,
    geometry: Geometry,
    /// The runs cover a bit for every cluster.
    bitmap: RunList,
}

impl UsedClusters {
    /// `boot` is the parsed `boot_sector`.
    pub(crate) fn read(
        source: &dyn BlockSource,
        partition: &Range<u64>,
        boot_sector: &[u8],
        boot: NtfsBoot,
    ) -> Result<Self, Failure> {
        let geometry = Geometry::parse(boot_sector, boot, partition)?;
        let first = FileRecord::parse(read_range(source, geometry.first_record())?)?;
        let mft = first.data_runs(geometry)?;
        // The rest of a fragmented `$MFT` may be described elsewhere, but is not needed.
        if !mft.covers((BITMAP_RECORD + 1) * geometry.record_size) {
            return Err("the run list of $MFT ends before $Bitmap".into());
        }

        let mut record = vec![0; boot.record_size as usize];
        mft.read(source, BITMAP_RECORD * geometry.record_size, &mut record)?;
        let bitmap = FileRecord::parse(record)?.data_runs(geometry)?;
        if !bitmap.covers(geometry.cluster_count.div_ceil(8)) {
            return Err("$Bitmap does not cover the volume".into());
        }
        Ok(Self {
            partition_len: partition.end - partition.start,
            geometry,
            bitmap,
        })
    }

    /// Returns one bit per cluster of `window`, least significant bit first, as a region map
    /// stores them. Everything after the last whole cluster of the volume is used.
    ///
    /// `window` is in bytes from the start of the partition and starts at a multiple of 8
    /// clusters. The caller bounds its length: the result has one byte for 8 clusters.
    pub fn within(&self, source: &dyn BlockSource, window: Range<u64>) -> Result<Vec<u8>, Error> {
        let invalid = |detail| Error::InvalidArgument { detail };
        // The bytes of the partition that one byte of the bitmap describes.
        let step = 8 * self.geometry.cluster_size;
        if window.start > window.end || window.end > self.partition_len {
            return Err(invalid("window is not inside the partition"));
        }
        if !window.start.is_multiple_of(step) {
            return Err(invalid("window does not start at a multiple of 8 clusters"));
        }
        let units = (window.end - window.start).div_ceil(self.geometry.cluster_size);
        let len = usize::try_from(units.div_ceil(8)).map_err(|_| invalid("window is too large"))?;

        // Whatever `$Bitmap` does not describe stays used.
        let mut used = vec![0xFF; len];
        let first = window.start / step;
        let clusters = self.geometry.cluster_count.saturating_sub(first * 8);
        let recorded = usize::try_from(clusters.div_ceil(8)).map_or(len, |bytes| bytes.min(len));
        self.bitmap.read(source, first, &mut used[..recorded])?;

        // Both ends can lie inside a byte.
        if let Some(byte) = usize::try_from(clusters / 8)
            .ok()
            .and_then(|index| used.get_mut(index))
        {
            *byte |= 0xFF << (clusters % 8);
        }
        if let Some(byte) = used.last_mut() {
            *byte &= 0xFF >> ((8 - units % 8) % 8);
        }
        Ok(used)
    }
}
