//! Reading what was written to a disk back and comparing it, before its partition tables are
//! written. Nothing is kept per chunk: the region maps are walked again.

use std::io;
use std::ops::Range;

use skugga_format::blob::{Blob, BlobId, BlobType};
use skugga_format::manifest::StreamContent;
use skugga_format::region_map::Chunk;
use skugga_repo::Region;

use super::{Restore, expect_not_cancelled};
use crate::Error;
use crate::error::TargetOp;
use crate::progress::Phase;

impl Restore<'_> {
    /// `erased` are the ranges that were filled with zeros before the content was written. What of
    /// them lies in no stored partition still has to hold zeros, and so have the `cleared` ends of
    /// the partitions without content.
    pub(super) fn read_back(
        &mut self,
        erased: &[Range<u64>],
        cleared: &[Range<u64>],
    ) -> Result<(), Error> {
        self.progress.start_phase(Phase::ReadBack);
        // As large as the largest chunk.
        let mut buffer = vec![0; self.chunk_size.bytes() as usize];
        // The cleared ends are left out of the erased ranges, so that each byte is read once.
        let mut taken = self.stored_partitions();
        taken.extend_from_slice(cleared);
        taken.sort_by_key(|range| range.start);
        let rest = outside(erased, &taken);
        for range in rest.into_iter().chain(cleared.iter().cloned()) {
            self.expect_zeros(range, &mut buffer)?;
        }
        for region in Region::all_of(self.manifest, self.chunk_size) {
            self.read_back_region(&region, &mut buffer)?;
        }
        self.progress.report();
        expect_not_cancelled(self.cancel)
    }

    /// Where the partitions with content are, in bytes.
    fn stored_partitions(&self) -> Vec<Range<u64>> {
        let streams = self.manifest.content().streams.iter();
        let stored = streams.filter(|stream| stream.content != StreamContent::NotStored);
        stored
            .map(|stream| {
                let start = stream.first_lba * self.sector_size();
                start..start + stream.len
            })
            .collect()
    }

    fn read_back_region(&self, region: &Region<'_>, buffer: &mut [u8]) -> Result<(), Error> {
        self.before_chunk()?;
        let map = region.parse_map(&self.blobs.read_blob(region.map_id)?)?;
        let mut offset = self.start_of(region);
        for (chunk, len) in region.chunks(&map) {
            match chunk {
                Chunk::Unused => (),
                Chunk::Zero => self.expect_zeros(offset..offset + len, buffer)?,
                // No chunk is larger than the buffer.
                Chunk::Data(id) => self.expect_data(offset, id, &mut buffer[..len as usize])?,
            }
            self.progress.counts().update(len, 0);
            offset += len;
        }
        Ok(())
    }

    fn expect_zeros(&self, range: Range<u64>, buffer: &mut [u8]) -> Result<(), Error> {
        for start in range.clone().step_by(buffer.len()) {
            let len = (range.end - start).min(buffer.len() as u64) as usize;
            let is_zero = |found: &[u8]| found.iter().all(|&byte| byte == 0);
            self.expect_read(start, &mut buffer[..len], is_zero)?;
        }
        Ok(())
    }

    fn expect_data(&self, offset: u64, id: &BlobId, buffer: &mut [u8]) -> Result<(), Error> {
        let chunk_size = self.chunk_size;
        self.expect_read(offset, buffer, |found| {
            let blob = Blob::new(BlobType::Data, found, chunk_size);
            blob.is_ok_and(|blob| blob.id() == *id)
        })
    }

    /// Fails unless the target holds from `offset` what `is_written` accepts.
    fn expect_read(
        &self,
        offset: u64,
        buf: &mut [u8],
        is_written: impl FnOnce(&[u8]) -> bool,
    ) -> Result<(), Error> {
        self.before_chunk()?;
        let read = self.target.read_back(offset, buf);
        let compared = read.and_then(|()| match is_written(buf) {
            true => Ok(()),
            false => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the disk holds other content than what was written",
            )),
        });
        compared.map_err(Error::target(TargetOp::ReadBack { offset }))
    }
}

/// The parts of `ranges` that lie in none of `taken`, which is sorted by the start.
fn outside(ranges: &[Range<u64>], taken: &[Range<u64>]) -> Vec<Range<u64>> {
    let mut left = Vec::new();
    for range in ranges {
        let mut start = range.start;
        for other in taken {
            left.push(start..other.start.min(range.end));
            start = start.max(other.end);
        }
        left.push(start..range.end);
    }
    left.retain(|part| !part.is_empty());
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each pair is the start and the end of a range.
    fn ranges(pairs: &[(u64, u64)]) -> Vec<Range<u64>> {
        pairs.iter().map(|&(start, end)| start..end).collect()
    }

    #[test]
    fn only_what_is_in_no_partition_is_left_of_a_range() {
        let areas = ranges(&[(0, 100), (900, 1000)]);
        // The partitions, and what is left.
        type Case<'a> = (&'a [(u64, u64)], &'a [(u64, u64)]);
        let cases: [Case<'_>; 7] = [
            (&[], &[(0, 100), (900, 1000)]),
            (&[(200, 300)], &[(0, 100), (900, 1000)]),
            (
                &[(10, 20), (30, 40)],
                &[(0, 10), (20, 30), (40, 100), (900, 1000)],
            ),
            (&[(50, 200), (800, 950)], &[(0, 50), (950, 1000)]),
            (&[(0, 100)], &[(900, 1000)]),
            (&[(50, 920)], &[(0, 50), (920, 1000)]),
            (&[(0, 1000)], &[]),
        ];
        for (taken, expected) in cases {
            let left = outside(&areas, &ranges(taken));
            assert_eq!(left, ranges(expected), "{taken:?}");
        }
    }
}
