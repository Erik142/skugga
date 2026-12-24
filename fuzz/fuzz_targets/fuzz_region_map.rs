//! Parses arbitrary bytes as a region map. The input starts with the stream parameters: chunk
//! size selector, whose highest bit says that the stream holds all sectors, log2 of the
//! allocation unit and the number of bytes the region covers.
#![no_main]

mod common;

use imgtool_format::region_map::{
    AllocationUnit, CHUNKS_PER_REGION, Chunk, RegionMap, RegionShape,
};
use libfuzzer_sys::fuzz_target;

const ALL_SECTORS: u8 = 0x80;

fuzz_target!(|input: &[u8]| {
    let Some((&[selector, unit_log2], rest)) = input.split_first_chunk() else {
        return;
    };
    let Some((len, bytes)) = rest.split_first_chunk() else {
        return;
    };
    let chunk_size = common::chunk_size(selector & !ALL_SECTORS);
    let all_sectors = selector & ALL_SECTORS != 0;
    let Some(Ok(unit)) = 1u32.checked_shl(unit_log2.into()).map(AllocationUnit::new) else {
        return;
    };
    // Keeps valid lengths as they are, and reaches one byte above the limit.
    let region_len = u64::from(CHUNKS_PER_REGION) * u64::from(chunk_size.bytes());
    let len = u64::from_le_bytes(*len) % (region_len + 2);
    let Ok(shape) = RegionShape::new(chunk_size, unit, len) else {
        return;
    };
    let shape = if all_sectors {
        shape.with_all_units_used()
    } else {
        shape
    };
    let Ok(map) = RegionMap::parse(bytes, &shape) else {
        return;
    };
    common::accepted(0);
    assert_eq!(map.encode(), bytes);
    if all_sectors {
        assert!(!map.chunks().contains(&Chunk::Unused));
    }
});
