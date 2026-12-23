//! Parses arbitrary bytes as a manifest, as the whole file or without its trailer.
#![no_main]

mod common;

use imgtool_format::manifest::Manifest;
use libfuzzer_sys::fuzz_target;

const KNOWN_TAGS: [u16; 6] = [1, 2, 3, 4, 5, 6];

fuzz_target!(|input: &[u8]| {
    let Some((mode, file)) = common::sealed_input(input) else {
        return;
    };
    let Some((repository, backup)) = common::header_ids(&file) else {
        return;
    };
    let chunk_size = common::chunk_size(mode >> 1);
    let parse = |file: &[u8]| Manifest::parse(file, repository, backup, chunk_size);
    let Ok(manifest) = parse(&file) else {
        return;
    };
    common::accepted(mode);
    let encoded = manifest.encode();
    if common::check_encoding(&file, &KNOWN_TAGS, &encoded) {
        assert_eq!(parse(&encoded), Ok(manifest));
    }
});
