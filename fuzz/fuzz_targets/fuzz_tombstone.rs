//! Parses arbitrary bytes as a tombstone file, as the whole file or without its trailer.
#![no_main]

mod common;

use imgtool_format::tombstone::Tombstone;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let Some((mode, file)) = common::sealed_input(input) else {
        return;
    };
    let Some((repository, id)) = common::header_ids(&file) else {
        return;
    };
    let Ok(tombstone) = Tombstone::parse(&file, repository, id) else {
        return;
    };
    common::accepted(mode);
    assert_eq!(tombstone.encode(), file);
});
