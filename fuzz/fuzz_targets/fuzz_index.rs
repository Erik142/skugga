//! Parses arbitrary bytes as an index file, as the whole file or without its trailer.
#![no_main]

mod common;

use imgtool_format::index::Index;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let Some((mode, file)) = common::sealed_input(input) else {
        return;
    };
    let Some((repository, id)) = common::header_ids(&file) else {
        return;
    };
    let chunk_size = common::chunk_size(mode >> 1);
    let Ok(index) = Index::parse(&file, repository, id, chunk_size) else {
        return;
    };
    common::accepted(mode);
    assert_eq!(index.encode(), file);
});
