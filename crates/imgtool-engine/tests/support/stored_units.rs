//! What a backup must hold of a partition, worked out without any code of the engine.

use std::ops::Range;

use imgtool_format::region_map::Chunk;

use crate::backup_content::StoredStream;
use crate::ntfs_image::bit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Unused,
    Data,
    Zero,
}

/// The position of a unit or chunk of `size` bytes in a partition of `len` bytes.
fn position(index: usize, size: usize, len: usize) -> Range<usize> {
    index * size..len.min((index + 1) * size)
}

fn kind(chunk: &[u8], units: &[bool]) -> Kind {
    if !units.contains(&true) {
        Kind::Unused
    } else if chunk == vec![0; chunk.len()] {
        Kind::Zero
    } else {
        Kind::Data
    }
}

pub struct Expected {
    /// The content of the partition, with zeros in the units that are not used.
    bytes: Vec<u8>,
    used: Vec<bool>,
    pub kinds: Vec<Kind>,
    pub used_bytes: u64,
}

impl Expected {
    /// `used` has an entry for each `unit` bytes, the last of which can be cut off.
    pub fn new(content: &[u8], unit: usize, used: &[bool], chunk_size: usize) -> Self {
        assert_eq!(used.len(), content.len().div_ceil(unit));
        let mut bytes = content.to_vec();
        let units = || used.iter().copied().enumerate();
        for (index, _) in units().filter(|(_, used)| !used) {
            bytes[position(index, unit, content.len())].fill(0);
        }
        let used_bytes = units()
            .filter(|(_, used)| *used)
            .map(|(index, _)| position(index, unit, content.len()).len() as u64)
            .sum();
        let kinds = (0..content.len().div_ceil(chunk_size))
            .map(|slot| position(slot, chunk_size, content.len()))
            .map(|chunk| {
                let units = chunk.start / unit..chunk.end.div_ceil(unit);
                kind(&bytes[chunk], &used[units])
            })
            .collect();
        Self {
            bytes,
            used: used.to_vec(),
            kinds,
            used_bytes,
        }
    }

    /// For a partition that is stored in full.
    pub fn all(content: &[u8], chunk_size: usize) -> Self {
        let used = vec![true; content.len().div_ceil(4096)];
        Self::new(content, 4096, &used, chunk_size)
    }

    pub fn check(&self, stored: &StoredStream, case: &str) {
        assert_eq!(stored.bytes.len(), self.bytes.len(), "{case}: length");
        if stored.bytes != self.bytes {
            let mut pairs = stored.bytes.iter().zip(&self.bytes);
            let at = pairs.position(|(stored, expected)| stored != expected);
            panic!("{case}: content differs at {at:?}");
        }

        assert_eq!(stored.used.len(), self.used.len().div_ceil(8), "{case}");
        for unit in 0..stored.used.len() * 8 {
            // Bits after the last unit are not set.
            let expected = self.used.get(unit) == Some(&true);
            assert_eq!(bit(&stored.used, unit), expected, "{case}: unit {unit}");
        }

        let kinds = stored.chunks.iter().map(|chunk| match chunk {
            Chunk::Unused => Kind::Unused,
            Chunk::Data(_) => Kind::Data,
            Chunk::Zero => Kind::Zero,
        });
        assert_eq!(kinds.collect::<Vec<_>>(), self.kinds, "{case}: chunks");
    }

    /// The positions in the partition of the chunks that have no used unit.
    pub fn unused_chunks(&self, chunk_size: usize) -> impl Iterator<Item = Range<usize>> {
        let slots = self.kinds.iter().enumerate();
        slots
            .filter(|(_, kind)| **kind == Kind::Unused)
            .map(move |(slot, _)| slot * chunk_size..(slot + 1) * chunk_size)
    }
}
