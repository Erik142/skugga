//! Cutting partitions into regions, each of which gets a region map.

use std::ops::Range;

use imgtool_format::config::ChunkSize;
use imgtool_format::manifest::Stream;
use imgtool_format::region_map::{CHUNKS_PER_REGION, RegionShape};

/// Up to 1024 consecutive chunks of a stream.
pub(super) struct Region {
    pub(super) key: RegionKey,
    pub(super) shape: RegionShape,
    /// Its position in the source.
    pub(super) range: Range<u64>,
    /// One bit per allocation unit, as in a region map.
    pub(super) used: Vec<u8>,
    chunk_size: ChunkSize,
}

/// Sorts by stream, then by position in the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RegionKey {
    /// Position in the list of streams.
    pub(super) stream: usize,
    region: usize,
}

impl Region {
    /// The positions of its chunks in the source. Only the last one can be shorter than others.
    pub(super) fn chunks(&self) -> impl ExactSizeIterator<Item = Range<u64>> {
        let chunk_len = self.chunk_size.bytes();
        let count = (self.range.end - self.range.start).div_ceil(chunk_len.into());
        // At most 1024.
        (0..count as u32).map(move |slot| {
            let start = self.range.start + u64::from(slot) * u64::from(chunk_len);
            start..self.range.end.min(start + u64::from(chunk_len))
        })
    }
}

/// All regions of the streams, whose sectors are all used, in order.
pub(super) fn regions(
    streams: &[Stream],
    sector_size: u32,
    chunk_size: ChunkSize,
) -> impl Iterator<Item = Region> {
    let of_stream = move |(index, stream)| stream_regions(index, stream, sector_size, chunk_size);
    streams.iter().enumerate().flat_map(of_stream)
}

fn stream_regions(
    index: usize,
    stream: &Stream,
    sector_size: u32,
    chunk_size: ChunkSize,
) -> impl Iterator<Item = Region> {
    // The partition table was checked against the size of the source.
    let stream_start = stream.first_lba * u64::from(sector_size);
    let stream_end = stream_start + stream.len;
    let region_len = u64::from(CHUNKS_PER_REGION) * u64::from(chunk_size.bytes());
    (0..).map_while(move |region| {
        let shape = stream.region_shape(region, chunk_size)?;
        let start = stream_start + region as u64 * region_len;
        let range = start..stream_end.min(start + region_len);
        let units = (range.end - range.start).div_ceil(stream.allocation_unit.bytes().into());
        Some(Region {
            key: RegionKey {
                stream: index,
                region,
            },
            shape,
            range,
            used: all_used(units),
            chunk_size,
        })
    })
}

/// A bitmap in which `units` units are used, at most 2^23.
fn all_used(units: u64) -> Vec<u8> {
    let mut used = vec![0xFF; units.div_ceil(8) as usize];
    if let (Some(last), rest @ 1..) = (used.last_mut(), units % 8) {
        *last = (1 << rest) - 1;
    }
    used
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_of_all_used_units_has_no_bit_after_its_end() {
        for (units, expected) in [
            (1, vec![0b1]),
            (7, vec![0x7F]),
            (8, vec![0xFF]),
            (9, vec![0xFF, 0b1]),
            (16, vec![0xFF, 0xFF]),
        ] {
            assert_eq!(all_used(units), expected, "{units}");
        }
    }
}
