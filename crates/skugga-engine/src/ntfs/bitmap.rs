//! Used clusters from `$Bitmap`.

use std::ops::Range;
use std::slice;

use skugga_format::gpt::SectorSize;

use crate::Error;
use crate::ntfs::boot::Geometry;
use crate::ntfs::record::FileRecord;
use crate::ntfs::runlist::RunList;
use crate::ntfs::volume::{BITMAP_RECORD, Failure, Mft};
use crate::source::{BlockSource, read_range};

/// How much of `$Bitmap` is checked at once.
const PIECE_LEN: usize = 64 << 10;

const TOO_SHORT: &str = "$Bitmap does not cover the volume";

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
    /// Succeeds only if all rules for trusting `$Bitmap` hold. `sector_size` is that of the disk.
    pub(crate) fn read(
        source: &dyn BlockSource,
        partition: &Range<u64>,
        boot_sector: &[u8],
        sector_size: SectorSize,
    ) -> Result<Self, Failure> {
        let geometry = Geometry::parse(boot_sector, partition, sector_size)?;
        let mft = Mft::read(source, geometry)?;
        let bitmap = mft.record(source, BITMAP_RECORD)?.whole_data(geometry)?;
        if !bitmap.holds(geometry.cluster_count.div_ceil(8)) {
            return Err(TOO_SHORT.into());
        }
        let bitmap = bitmap.runs;
        let read = |offset, buf: &mut [u8]| bitmap.read(source, offset, buf);
        check_system_clusters(geometry, &bitmap, &read)?;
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
        let read = |offset, buf: &mut [u8]| self.bitmap.read(source, offset, buf);
        used_within(self.geometry, self.partition_len, window, &read)
    }
}

/// Fills a buffer from an offset in the bitmap of a volume, which has a bit for every cluster. It
/// is not asked for bytes after the one with the last cluster.
pub(crate) type ReadBitmap<'a> = dyn Fn(u64, &mut [u8]) -> Result<(), Error> + 'a;

/// [`UsedClusters::within`] for a bitmap from anywhere.
pub(crate) fn used_within(
    geometry: Geometry,
    partition_len: u64,
    window: Range<u64>,
    read: &ReadBitmap<'_>,
) -> Result<Vec<u8>, Error> {
    let invalid = |detail: &'static str| Error::InvalidArgument {
        detail: detail.into(),
    };
    // The bytes of the partition that one byte of the bitmap describes.
    let step = 8 * geometry.cluster_size;
    if window.start > window.end || window.end > partition_len {
        return Err(invalid("window is not inside the partition"));
    }
    if !window.start.is_multiple_of(step) {
        return Err(invalid("window does not start at a multiple of 8 clusters"));
    }
    let units = (window.end - window.start).div_ceil(geometry.cluster_size);
    let len = usize::try_from(units.div_ceil(8)).map_err(|_| invalid("window is too large"))?;

    // Whatever the bitmap does not describe stays used.
    let mut used = vec![0xFF; len];
    let first = window.start / step;
    let clusters = geometry.cluster_count.saturating_sub(first * 8);
    let recorded = usize::try_from(clusters.div_ceil(8)).map_or(len, |bytes| bytes.min(len));
    read(first, &mut used[..recorded])?;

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

/// A bitmap that marks clusters as unused which are certainly in use is not trusted.
/// `bitmap_file` is where `$Bitmap` is.
pub(crate) fn check_system_clusters(
    geometry: Geometry,
    bitmap_file: &RunList,
    read: &ReadBitmap<'_>,
) -> Result<(), Failure> {
    let boot_sector = 0..1;
    let first_record = geometry.first_record_clusters();
    for (clusters, reason) in [
        (
            slice::from_ref(&boot_sector),
            "$Bitmap marks the boot sector as unused",
        ),
        (
            slice::from_ref(&first_record),
            "$Bitmap marks $MFT as unused",
        ),
        (bitmap_file.runs(), "$Bitmap marks itself as unused"),
    ] {
        check_marked(read, clusters, reason)?;
    }
    Ok(())
}

/// Finds `$Bitmap` of a volume that may be in use, so that its content may be behind.
pub(crate) fn find_bitmap(
    source: &dyn BlockSource,
    geometry: Geometry,
) -> Result<RunList, Failure> {
    let first = FileRecord::parse(read_range(source, geometry.first_record())?)?;
    let mft = first.data(geometry)?;
    let len = geometry.record_size;
    if !mft.holds((BITMAP_RECORD + 1) * len) {
        return Err("the run list of $MFT ends before $Bitmap".into());
    }
    let start = mft.runs.runs().first().map(|run| run.start);
    if start != Some(geometry.first_record_clusters().start) {
        return Err("$MFT does not start where the boot sector says".into());
    }
    // At most 4 KiB.
    let mut record = vec![0; len as usize];
    mft.runs.read(source, BITMAP_RECORD * len, &mut record)?;
    let bitmap = FileRecord::parse(record)?.whole_data(geometry)?;
    if !bitmap.holds(geometry.cluster_count.div_ceil(8)) {
        return Err(TOO_SHORT.into());
    }
    Ok(bitmap.runs)
}

fn check_marked(
    read: &ReadBitmap<'_>,
    clusters: &[Range<u64>],
    reason: &'static str,
) -> Result<(), Failure> {
    for run in clusters {
        if !marks(read, run)? {
            return Err(reason.into());
        }
    }
    Ok(())
}

/// Whether the bitmap records all `clusters` as used. They are inside the volume.
fn marks(read: &ReadBitmap<'_>, clusters: &Range<u64>) -> Result<bool, Error> {
    let end = clusters.end.div_ceil(8);
    for start in (clusters.start / 8..end).step_by(PIECE_LEN) {
        let left = usize::try_from(end - start).unwrap_or(usize::MAX);
        let mut piece = vec![0; left.min(PIECE_LEN)];
        read(start, &mut piece)?;
        if !all_set(&piece, start * 8, clusters) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether the bits of `clusters` are set. Every byte describes at least one of them, and the
/// first byte starts with cluster `first`.
fn all_set(piece: &[u8], first: u64, clusters: &Range<u64>) -> bool {
    piece.iter().zip((first..).step_by(8)).all(|(byte, first)| {
        let before = clusters.start.saturating_sub(first);
        let after = (first + 8).saturating_sub(clusters.end);
        let wanted = 0xFF << before & 0xFF >> after;
        byte & wanted == wanted
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_bits_of_the_clusters_count() {
        // Content from cluster 16 on, clusters, whether their bits are set.
        let rows: [(&[u8], Range<u64>, bool); 9] = [
            (&[0xFF], 16..24, true),
            (&[0x7F], 16..24, false),
            (&[0xFE], 16..24, false),
            (&[0x7F], 16..23, true),
            (&[0xFE], 17..24, true),
            (&[0b0001_0000], 20..21, true),
            (&[0b1110_1111], 20..21, false),
            (&[0x80, 0xFF, 0x01], 23..33, true),
            (&[0x80, 0xFB, 0x01], 23..33, false),
        ];
        for (piece, clusters, expected) in rows {
            let result = all_set(piece, 16, &clusters);
            assert_eq!(result, expected, "{clusters:?} in {piece:02X?}");
        }
    }
}
