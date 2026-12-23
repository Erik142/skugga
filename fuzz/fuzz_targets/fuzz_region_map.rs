//! Parses arbitrary bytes as a region map. The input starts with the stream parameters: chunk
//! size selector, log2 of the allocation unit and the number of bytes the region covers.
#![no_main]

mod common;

use imgtool_format::region_map::{AllocationUnit, CHUNKS_PER_REGION, RegionMap, RegionShape};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let Some((&[selector, unit_log2], rest)) = input.split_first_chunk() else {
        return;
    };
    let Some((len, bytes)) = rest.split_first_chunk() else {
        return;
    };
    let chunk_size = common::chunk_size(selector);
    let Some(Ok(unit)) = 1u32.checked_shl(unit_log2.into()).map(AllocationUnit::new) else {
        return;
    };
    // Keeps valid lengths as they are, and reaches one byte above the limit.
    let region_len = u64::from(CHUNKS_PER_REGION) * u64::from(chunk_size.bytes());
    let len = u64::from_le_bytes(*len) % (region_len + 2);
    let Ok(shape) = RegionShape::new(chunk_size, unit, len) else {
        return;
    };
    let Ok(map) = RegionMap::parse(bytes, &shape) else {
        return;
    };
    common::accepted(0);
    assert_eq!(map.encode(), bytes);
});
