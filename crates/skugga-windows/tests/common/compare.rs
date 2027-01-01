//! Compares what a backup holds of a volume with the reference copy of its snapshot.

use std::ops::Range;

use super::reference::{ReferenceCopy, is_set};

/// Each with the number of the unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Difference {
    /// Used in the snapshot, but not in the backup.
    Missing(u64),
    /// Used in the backup, but not in the snapshot.
    Surplus(u64),
    /// Other bytes than in the snapshot. Unused units have to be zero.
    Content(u64),
}

pub struct Comparison {
    pub differences: Vec<Difference>,
    /// How many units of shadow storage have other bytes, which is no difference.
    pub skipped: usize,
}

/// `used` has one bit for each unit, and `chunks` have the whole content in order.
///
/// A unit of shadow storage, and a free one that the snapshot did not keep, only has to be stored.
pub fn compare_all(
    copy: &ReferenceCopy,
    used: &[u8],
    chunks: impl Iterator<Item = Vec<u8>>,
) -> Comparison {
    assert_eq!(used.len() as u64, copy.units().div_ceil(8), "bitmap");
    let mut found = Vec::new();
    for unit in 0..copy.units() {
        match (copy.is_used(unit), is_set(used, unit)) {
            (true, false) => found.push(Difference::Missing(unit)),
            (false, true) => found.push(Difference::Surplus(unit)),
            (true, true) | (false, false) => {}
        }
    }
    let (mut offset, mut skipped) = (0, 0);
    for chunk in chunks {
        let mut differing = copy.differing(offset, &chunk);
        let all = differing.len();
        differing.retain(|&it| !copy.is_shadow_storage(it));
        skipped += all - differing.len();
        differing.retain(|&it| !copy.is_unsteady(it));
        found.extend(differing.into_iter().map(Difference::Content));
        offset += chunk.len() as u64;
    }
    assert_eq!(offset, copy.shape().len, "length of the content");
    Comparison {
        differences: found,
        skipped,
    }
}

/// The chunks of two reference copies that a second backup may store.
pub struct ChangedChunks {
    /// Those that differ.
    pub differing: u64,
    /// Those that are equal, but have a unit of shadow storage that returned something else to a
    /// backup or to the second read.
    pub shadow_storage: u64,
}

pub fn changed_chunks(
    first: &ReferenceCopy,
    second: &ReferenceCopy,
    chunk_size: u32,
) -> ChangedChunks {
    assert_eq!(first.shape(), second.shape());
    let len = first.shape().len;
    let starts = (0..len).step_by(chunk_size as usize);
    let chunks = starts.map(|start| start..len.min(start + u64::from(chunk_size)));
    let differs = |chunk: &Range<u64>| {
        let bytes = usize::try_from(chunk.end - chunk.start).unwrap();
        first.read(chunk.start, bytes) != second.read(chunk.start, bytes)
    };
    let (differing, equal): (Vec<_>, Vec<_>) = chunks.partition(differs);
    let has_shadow_storage = |chunk: &&Range<u64>| {
        let mut units = first.units_of(chunk);
        units.any(|unit| first.is_shadow_storage(unit) || second.is_shadow_storage(unit))
    };
    ChangedChunks {
        differing: differing.len() as u64,
        shadow_storage: equal.iter().filter(has_shadow_storage).count() as u64,
    }
}
