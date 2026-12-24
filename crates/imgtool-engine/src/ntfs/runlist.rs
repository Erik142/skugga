//! Run lists: where the clusters of a non-resident attribute are.

use std::ops::Range;

use crate::Error;
use crate::ntfs::boot::Geometry;
use crate::source::BlockSource;

/// The clusters that hold the content of an attribute, in order. All lie inside the volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunList {
    geometry: Geometry,
    runs: Vec<Range<u64>>,
}

impl RunList {
    /// Returns `None` if the list is damaged, or has a run that is sparse or outside the volume.
    ///
    /// A run takes at least three bytes, so the result is at most six times as large as `bytes`,
    /// apart from spare capacity.
    pub fn parse(mut bytes: &[u8], geometry: Geometry) -> Option<Self> {
        let mut runs = Vec::new();
        let mut previous = 0;
        while *bytes.first()? != 0 {
            let (run, rest) = split_run(bytes, previous, geometry.cluster_count)?;
            previous = run.start;
            runs.push(run);
            bytes = rest;
        }
        Some(Self { geometry, runs })
    }

    pub fn runs(&self) -> &[Range<u64>] {
        &self.runs
    }

    /// Number of clusters. It is larger than the volume if hostile runs overlap often enough.
    pub fn clusters(&self) -> u64 {
        self.runs
            .iter()
            .fold(0, |sum, run| sum.saturating_add(run.end - run.start))
    }

    /// Whether the first `len` bytes of the attribute are in the runs.
    pub fn covers(&self, len: u64) -> bool {
        len.div_ceil(self.geometry.cluster_size) <= self.clusters()
    }

    /// Fills `buf` from `offset` in the attribute. Bytes after the last run are not changed.
    pub fn read(
        &self,
        source: &dyn BlockSource,
        offset: u64,
        mut buf: &mut [u8],
    ) -> Result<(), Error> {
        let mut skip = offset;
        for run in &self.runs {
            // Positions inside the volume do not overflow.
            let run_len = (run.end - run.start) * self.geometry.cluster_size;
            let skipped = skip.min(run_len);
            let left = usize::try_from(run_len - skipped).unwrap_or(usize::MAX);
            let (piece, rest) = buf.split_at_mut(left.min(buf.len()));
            let start = self.geometry.start + run.start * self.geometry.cluster_size;
            read_into(source, start + skipped, piece)?;
            buf = rest;
            skip -= skipped;
        }
        Ok(())
    }
}

fn read_into(source: &dyn BlockSource, offset: u64, buf: &mut [u8]) -> Result<(), Error> {
    if buf.is_empty() {
        return Ok(());
    }
    source
        .read_at(offset, buf)
        .map_err(|source| Error::Source { offset, source })
}

/// Splits after the first run. Its position is relative to the `previous` one.
fn split_run(bytes: &[u8], previous: u64, cluster_count: u64) -> Option<(Range<u64>, &[u8])> {
    let (&sizes, rest) = bytes.split_first()?;
    let (len, rest) = rest.split_at_checked((sizes & 0x0F).into())?;
    let (distance, rest) = rest.split_at_checked((sizes >> 4).into())?;
    // A sparse run has no distance.
    let start = previous.checked_add_signed(signed(distance)?)?;
    let end = start.checked_add_signed(signed(len)?)?;
    (start < end && end <= cluster_count).then_some((start..end, rest))
}

/// Decodes a little-endian number of 1 to 8 bytes.
fn signed(bytes: &[u8]) -> Option<i64> {
    let fill = if bytes.last()? & 0x80 == 0 { 0 } else { 0xFF };
    let mut value = [fill; 8];
    value.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some(i64::from_le_bytes(value))
}

#[cfg(test)]
mod tests {
    use imgtool_format::gpt::SectorSize;

    use super::*;

    /// A volume of 1000 clusters.
    fn geometry() -> Geometry {
        let mut sector = [0; 512];
        sector[11..13].copy_from_slice(&512_u16.to_le_bytes());
        sector[13] = 1;
        sector[40..48].copy_from_slice(&1000_u64.to_le_bytes());
        sector[64] = 2;
        Geometry::parse(&sector, &(0..1000 * 512), SectorSize::B512).unwrap()
    }

    /// First cluster and end of a run.
    type Bounds = (u64, u64);

    fn parse(bytes: &[u8]) -> Option<Vec<Bounds>> {
        let list = RunList::parse(bytes, geometry())?;
        Some(list.runs.iter().map(|run| (run.start, run.end)).collect())
    }

    #[test]
    fn runs_are_relative_to_the_previous_one() {
        let rows: [(&[u8], &[Bounds]); 6] = [
            (&[0], &[]),
            (&[0x11, 3, 10, 0, 0xFF], &[(10, 13)]),
            (&[0x11, 3, 10, 0x11, 2, 0xFE, 0], &[(10, 13), (8, 10)]),
            // Up to the last cluster, and a length of 8 bytes.
            (&[0x21, 1, 0xE7, 3, 0], &[(999, 1000)]),
            (&[0x18, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0], &[(0, 5)]),
            // 0x0080 is positive, 0x80 is not.
            (&[0x22, 0x80, 0, 0x80, 0, 0], &[(128, 256)]),
        ];
        for (bytes, expected) in rows {
            assert_eq!(parse(bytes).as_deref(), Some(expected), "{bytes:02X?}");
        }
    }

    #[test]
    fn damaged_sparse_and_outside_runs_are_refused() {
        let rows: [&[u8]; 14] = [
            &[],
            // No end, or cut off.
            &[0x11, 3, 10],
            &[0x11, 3],
            &[0x11],
            // Without a length, and with lengths of 0 and -1.
            &[0x10, 10, 0],
            &[0x11, 0, 10, 0],
            &[0x11, 0xFF, 10, 0],
            // Sparse.
            &[0x01, 3, 0],
            // Before the volume, across its end and behind it.
            &[0x11, 1, 0xFF, 0],
            &[0x21, 2, 0xE7, 3, 0],
            &[0x21, 1, 0xE8, 3, 0],
            // The end overflows.
            &[0x18, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F, 10, 0],
            // Numbers of 9 bytes.
            &[0x19, 1, 0, 0, 0, 0, 0, 0, 0, 0, 10, 0],
            &[0x91, 1, 10, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ];
        for bytes in rows {
            assert_eq!(parse(bytes), None, "{bytes:02X?}");
        }
    }
}
