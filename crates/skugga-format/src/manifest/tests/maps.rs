//! Region maps against what the manifest says was left out (format-freeze BR-01).

use super::*;
use crate::region_map::Chunk;

const REGION: u64 = 256 * MIB;

/// The second stream has two whole regions and one of a sector.
fn with_omitted_ranges() -> Manifest {
    let mut content = content();
    content.streams[1].len = 2 * REGION + 512;
    content.streams[1].map_ids = vec![BlobId::from_bytes([1; 32]); 3];
    with_tables(&mut content, 0);
    let ranges = [(8192, 4096), (REGION - 4096, 8192), (2 * REGION, 512)];
    let range = |(offset, len)| OmittedRange {
        offset,
        len,
        reason: OmitReason::PageFile,
    };
    content.omitted[0].ranges = ranges.map(range).to_vec();
    new(content).unwrap()
}

/// A map of zeros in which all but these units are used.
fn map_without(shape: &RegionShape, units: usize, unused: &[usize]) -> RegionMap {
    let mut used = vec![0; units.div_ceil(8)];
    for unit in (0..units).filter(|unit| !unused.contains(unit)) {
        used[unit / 8] |= 1 << (unit % 8);
    }
    let chunk = match used.iter().all(|byte| *byte == 0) {
        true => Chunk::Unused,
        false => Chunk::Zero,
    };
    RegionMap::new(shape, vec![chunk; units.div_ceil(64)], used).unwrap()
}

/// A range over the end of a region counts in both regions.
#[test]
fn map_with_a_used_unit_in_an_omitted_range_is_refused() {
    let manifest = with_omitted_ranges();
    let stream = &manifest.content().streams[1];
    let detail = "region map marks an omitted range as used";
    let units = (REGION / 4096) as usize;
    let last = units - 1;
    for (region, unused, is_valid) in [
        (0, &[2, last][..], true),
        (0, &[1, 3, last], false),
        (0, &[2, last - 1], false),
        (1, &[0], true),
        (1, &[1, last], false),
        (2, &[0], true),
        (2, &[], false),
    ] {
        let shape = stream.region_shape(region, CHUNK_SIZE).unwrap();
        let map = map_without(&shape, [units, units, 1][region], unused);
        let parsed = manifest.parse_map(&map.encode(), (stream, region), CHUNK_SIZE);
        let expected = match is_valid {
            true => Ok(map),
            false => Err(FormatError::Corrupt { detail }),
        };
        assert_eq!(parsed, expected, "region {region} without {unused:?}");
    }
}
