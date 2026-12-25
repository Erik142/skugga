//! What a restored image must hold, worked out from the source without any code of the engine.

use std::ops::Range;

use crate::images::Image;

/// Size of the entry array of a partition table, which fills whole sectors.
const ENTRIES: usize = 128 * 128;

/// What a backup holds of one partition.
pub enum Held {
    All,
    Nothing,
    /// The units of `size` bytes that are used. The last one can be cut off.
    Units {
        size: usize,
        used: Vec<bool>,
    },
}

/// The source with zeros in everything that the backup does not hold.
pub fn expected(source: &Image, sector_size: usize, held: &[Held]) -> Vec<u8> {
    assert_eq!(source.partitions.len(), held.len());
    let len = source.bytes.len();
    let mut kept = vec![
        0..2 * sector_size + ENTRIES,
        len - sector_size - ENTRIES..len,
    ];
    for (partition, held) in source.partitions.iter().zip(held) {
        match held {
            Held::All => kept.push(partition.clone()),
            Held::Nothing => {}
            Held::Units { size, used } => kept.extend(used_units(partition, *size, used)),
        }
    }

    let mut bytes = vec![0; len];
    for range in kept {
        bytes[range.clone()].copy_from_slice(&source.bytes[range]);
    }
    bytes
}

fn used_units<'a>(
    partition: &Range<usize>,
    size: usize,
    used: &'a [bool],
) -> impl Iterator<Item = Range<usize>> + use<'a> {
    let Range { start, end } = *partition;
    assert_eq!(used.len(), (end - start).div_ceil(size));
    let units = used.iter().enumerate().filter(|(_, used)| **used);
    units.map(move |(unit, _)| start + unit * size..end.min(start + (unit + 1) * size))
}

/// Like `assert_eq`, but does not print the images.
pub fn assert_same_image(found: &[u8], expected: &[u8], case: &str) {
    assert_eq!(found.len(), expected.len(), "{case}: length");
    if found != expected {
        let mut pairs = found.iter().zip(expected);
        let at = pairs.position(|(found, expected)| found != expected);
        panic!("{case}: content differs at {at:?}");
    }
}
