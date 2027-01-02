//! Compares a restored volume with the reference copy of the snapshot that was backed up. It uses
//! no code of the restore.

use super::reference::{ReferenceCopy, WINDOW};

/// What a restored volume has in the units that were used in the snapshot.
#[derive(Debug, PartialEq, Eq)]
pub struct Compared {
    /// The units with other bytes than in the snapshot.
    pub wrong: Vec<u64>,
    /// How many units of shadow storage have other bytes, which is not wrong.
    pub skipped: usize,
}

/// `read` returns bytes of the target, counted from the start of the volume.
///
/// What the target holds in unused units does not matter.
pub fn compare_restored(copy: &ReferenceCopy, read: impl Fn(u64, usize) -> Vec<u8>) -> Compared {
    let end = copy.shape().len;
    let (mut wrong, mut skipped) = (Vec::new(), 0);
    for start in (0..end).step_by(WINDOW) {
        let window = start..end.min(start + WINDOW as u64);
        if !copy.units_of(&window).any(|unit| copy.is_used(unit)) {
            continue;
        }
        let len = usize::try_from(window.end - start).unwrap();
        let found = read(start, len);
        assert_eq!(found.len(), len, "at {start}");
        let differing = copy.differing_used(start, &found).into_iter();
        let (shadow_storage, others): (Vec<_>, Vec<_>) =
            differing.partition(|&unit| copy.is_shadow_storage(unit));
        skipped += shadow_storage.len();
        wrong.extend(others);
    }
    Compared { wrong, skipped }
}
