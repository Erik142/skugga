//! Compares what a backup holds of a volume with the reference copy of its snapshot.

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

/// `used` has one bit for each unit, and `chunks` have the whole content in order.
///
/// A unit whose content the snapshot itself did not keep only has to be stored.
pub fn differences(
    copy: &ReferenceCopy,
    used: &[u8],
    chunks: impl Iterator<Item = Vec<u8>>,
) -> Vec<Difference> {
    assert_eq!(used.len() as u64, copy.units().div_ceil(8), "bitmap");
    let mut found = Vec::new();
    for unit in 0..copy.units() {
        match (copy.is_used(unit), is_set(used, unit)) {
            (true, false) => found.push(Difference::Missing(unit)),
            (false, true) => found.push(Difference::Surplus(unit)),
            (true, true) | (false, false) => {}
        }
    }
    let mut offset = 0;
    for chunk in chunks {
        let differing = copy.differing(offset, &chunk);
        let differing = differing.into_iter().filter(|&it| !copy.is_unsteady(it));
        found.extend(differing.map(Difference::Content));
        offset += chunk.len() as u64;
    }
    assert_eq!(offset, copy.shape().len, "length of the content");
    found
}
