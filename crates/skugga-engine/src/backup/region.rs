//! Cutting partitions into regions, each of which gets a region map.

use std::ops::Range;

use skugga_format::config::ChunkSize;
use skugga_format::manifest::StreamContent;
use skugga_format::region_map::{CHUNKS_PER_REGION, RegionShape};

use super::partitions::{Planned, source_range};
use crate::Error;
use crate::source::BlockSource;

/// Up to 1024 consecutive chunks of a stream.
pub(super) struct Region {
    pub(super) key: RegionKey,
    pub(super) shape: RegionShape,
    chunk_size: ChunkSize,
    units: Units,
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
        let range = &self.units.range;
        let count = (range.end - range.start).div_ceil(self.chunk_size.bytes().into());
        // At most 1024.
        (0..count as usize).map(|slot| self.chunk(slot))
    }

    /// The position of one of its chunks in the source.
    pub(super) fn chunk(&self, slot: usize) -> Range<u64> {
        let range = &self.units.range;
        let chunk_len = u64::from(self.chunk_size.bytes());
        let start = range.start + slot as u64 * chunk_len;
        start..range.end.min(start + chunk_len)
    }

    /// Cuts the chunks into runs of up to `max_len`, and says of each whether all its chunks have
    /// used units or none.
    pub(super) fn runs(&self, max_len: usize) -> Vec<Run> {
        let is_used = |chunk| self.units.any_used(&chunk);
        cut(self.chunks().map(is_used), max_len)
    }

    pub(super) const fn units(&self) -> &Units {
        &self.units
    }
}

/// Consecutive slots of the same kind, and whether they are used.
type Run = (Range<usize>, bool);

/// Cuts a sequence into runs of the same value that are not longer than `max_len`.
fn cut(values: impl Iterator<Item = bool>, max_len: usize) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for (index, value) in values.enumerate() {
        match runs.last_mut() {
            Some((run, last)) if *last == value && run.len() < max_len => run.end += 1,
            _ => runs.push((index..index + 1, value)),
        }
    }
    runs
}

/// The allocation units of a part of the source, and which of them are used.
pub(super) struct Units {
    /// Starts with a unit. The last unit can be cut off.
    range: Range<u64>,
    /// Size of a unit in bytes.
    size: u64,
    /// One bit per unit, as in a region map.
    used: Vec<u8>,
}

impl Units {
    pub(super) fn bitmap(&self) -> &[u8] {
        &self.used
    }

    /// Whether a used unit lies at least partly in `chunk`, a position in the source.
    pub(super) fn any_used(&self, chunk: &Range<u64>) -> bool {
        self.of(chunk).any(|unit| self.is_used(unit))
    }

    /// Replaces unused units in the content of `chunk` with zeros.
    pub(super) fn clear_unused(&self, chunk: &Range<u64>, bytes: &mut [u8]) {
        for unit in self.of(chunk).filter(|&unit| !self.is_used(unit)) {
            let unit = self.position(unit);
            // A unit can be larger than a chunk. Both ends are inside the chunk.
            let start = unit.start.max(chunk.start) - chunk.start;
            let end = unit.end.min(chunk.end) - chunk.start;
            bytes[start as usize..end as usize].fill(0);
        }
    }

    /// Size of all used units in bytes.
    pub(super) fn used_bytes(&self) -> u64 {
        self.of(&self.range)
            .filter(|&unit| self.is_used(unit))
            .map(|unit| self.position(unit))
            .map(|unit| unit.end - unit.start)
            .sum()
    }

    /// The units that lie at least partly in `chunk`.
    fn of(&self, chunk: &Range<u64>) -> Range<u64> {
        let start = (chunk.start - self.range.start) / self.size;
        start..(chunk.end - self.range.start).div_ceil(self.size)
    }

    fn is_used(&self, unit: u64) -> bool {
        // At most 2^23 units.
        self.used[(unit / 8) as usize] >> (unit % 8) & 1 != 0
    }

    fn position(&self, unit: u64) -> Range<u64> {
        let start = self.range.start + unit * self.size;
        start..self.range.end.min(start + self.size)
    }
}

/// All regions of the stored streams, in order. The used units of a region are only read when
/// the iterator gets to it.
pub(super) fn regions<'a>(
    source: &'a dyn BlockSource,
    planned: &'a [Planned],
    sector_size: u32,
    chunk_size: ChunkSize,
) -> impl Iterator<Item = Result<Region, Error>> + 'a {
    let is_stored =
        |(_, planned): &(_, &Planned)| planned.stream.content != StreamContent::NotStored;
    let streams = planned.iter().enumerate().filter(is_stored);
    streams.flat_map(move |(index, planned)| {
        let partition = source_range(&planned.stream, sector_size);
        (0..).map_while(move |region| {
            let shape = planned.stream.region_shape(region, chunk_size)?;
            let key = RegionKey {
                stream: index,
                region,
            };
            let units = read_units(source, planned, &partition, region_window(key, chunk_size));
            Some(units.map(|units| Region {
                key,
                shape,
                chunk_size,
                units,
            }))
        })
    })
}

/// The bytes of a stream that a region covers, if the stream does not end before.
fn region_window(key: RegionKey, chunk_size: ChunkSize) -> Range<u64> {
    let len = u64::from(CHUNKS_PER_REGION) * u64::from(chunk_size.bytes());
    let start = key.region as u64 * len;
    start..start + len
}

/// `window` is relative to the partition. Its start is inside, but not always its end.
fn read_units(
    source: &dyn BlockSource,
    planned: &Planned,
    partition: &Range<u64>,
    window: Range<u64>,
) -> Result<Units, Error> {
    let window = window.start..window.end.min(planned.stream.len);
    let size = u64::from(planned.stream.allocation_unit.bytes());
    let used = match &planned.clusters {
        // A region has at least 32 clusters, and their number is a multiple of 8.
        Some(clusters) => clusters.within(source, window.clone())?,
        None => all_used((window.end - window.start).div_ceil(size)),
    };
    Ok(Units {
        range: partition.start + window.start..partition.start + window.end,
        size,
        used,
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

    #[test]
    fn runs_end_with_the_value_and_at_the_greatest_length() {
        let rows: [(&[u8], &[Run]); 4] = [
            (&[], &[]),
            (&[1], &[(0..1, true)]),
            (
                &[1, 1, 1, 1, 1],
                &[(0..2, true), (2..4, true), (4..5, true)],
            ),
            (
                &[0, 1, 1, 0, 0, 0],
                &[(0..1, false), (1..3, true), (3..5, false), (5..6, false)],
            ),
        ];
        for (values, expected) in rows {
            let runs = cut(values.iter().map(|&value| value == 1), 2);
            assert_eq!(runs, expected, "{values:?}");
        }
    }

    /// Units of 4 bytes from position 100, of which the last has 2.
    #[test]
    fn only_bytes_in_unused_units_are_cleared() {
        let units = |used| Units {
            range: 100..118,
            size: 4,
            used: vec![used],
        };
        // Used units, chunk, whether it has used units, its content.
        let rows: [(u8, Range<u64>, bool, &[u8]); 8] = [
            (0b1_1111, 100..108, true, &[1; 8]),
            (0b0_0010, 100..108, true, &[0, 0, 0, 0, 1, 1, 1, 1]),
            (0b0_0001, 100..108, true, &[1, 1, 1, 1, 0, 0, 0, 0]),
            (0b0_0100, 100..108, false, &[0; 8]),
            (0b1_0000, 116..118, true, &[1; 2]),
            (0b0_1000, 116..118, false, &[0; 2]),
            // Chunks smaller than a unit.
            (0b0_0010, 106..108, true, &[1; 2]),
            (0b0_0010, 108..110, false, &[0; 2]),
        ];
        for (used, chunk, any_used, expected) in rows {
            let units = units(used);
            let mut bytes = vec![1; expected.len()];
            units.clear_unused(&chunk, &mut bytes);
            assert_eq!(bytes, expected, "{used:#b}, {chunk:?}");
            assert_eq!(units.any_used(&chunk), any_used, "{used:#b}, {chunk:?}");
        }
        for (used, bytes) in [(0, 0), (0b0_1001, 8), (0b1_0000, 2), (0b1_1111, 18)] {
            assert_eq!(units(used).used_bytes(), bytes, "{used:#b}");
        }
    }
}
