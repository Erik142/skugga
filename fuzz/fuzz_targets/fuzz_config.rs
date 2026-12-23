//! Parses arbitrary bytes as `repo.cfg`, as the whole file or without its trailer.
#![no_main]

mod common;

use imgtool_format::config::Config;
use libfuzzer_sys::fuzz_target;

const CONFIG_TAG: u16 = 100;

fuzz_target!(|input: &[u8]| {
    let Some((mode, file)) = common::sealed_input(input) else {
        return;
    };
    let Ok(config) = Config::parse(&file) else {
        return;
    };
    common::accepted(mode);
    let encoded = config.encode();
    if common::check_encoding(&file, &[CONFIG_TAG], &encoded) {
        assert_eq!(Config::parse(&encoded), Ok(config));
    }
});
