//! Parses arbitrary bytes as `repo.cfg`.
//!
//! The first input byte selects the mode: the rest is either the whole file, or the file without
//! its trailer, which is then added so that the fuzzer gets past the checksum.
#![no_main]

use imgtool_format::config::{ChunkSize, Config, DEFAULT_PACK_SIZE};
use imgtool_format::header::{HEADER_LEN, ObjectId, TRAILER_LEN, seal};
use libfuzzer_sys::{fuzz_mutator, fuzz_target, fuzzer_mutate};

const MODE_RAW: u8 = 0;
const MODE_SEAL: u8 = 1;
/// Length of a file that contains only the config section.
const MINIMAL_LEN: usize = 144;

fuzz_target!(|input: &[u8]| {
    let Some((mode, bytes)) = input.split_first() else {
        return;
    };
    let mut file = bytes.to_vec();
    if mode & 1 == MODE_SEAL {
        seal(&mut file);
    }
    let Ok(config) = Config::parse(&file) else {
        return;
    };
    let encoded = config.encode();
    if file.len() == MINIMAL_LEN {
        assert_eq!(encoded, file);
    } else {
        // Unknown optional sections were skipped; everything else must survive.
        assert!(file.len() > MINIMAL_LEN);
        assert_eq!(encoded.len(), MINIMAL_LEN);
        assert_eq!(Config::parse(&encoded), Ok(config));
    }
});

// The corpus is not committed, and from nothing the fuzzer does not find an accepted file within
// a minute. Inputs too short to hold a header are therefore replaced by a valid file.
fuzz_mutator!(|data: &mut [u8], size: usize, max_size: usize, seed: u32| {
    if size <= HEADER_LEN && max_size > MINIMAL_LEN {
        let input = valid_input(seed);
        data[..input.len()].copy_from_slice(&input);
        return input.len();
    }
    fuzzer_mutate(data, size, max_size)
});

fn valid_input(seed: u32) -> Vec<u8> {
    let id = ObjectId::from_bytes([0x5a; 16]);
    let mut file = Config::new(id, ChunkSize::DEFAULT, 0, DEFAULT_PACK_SIZE)
        .expect("the default settings are valid")
        .encode();
    if seed & 1 == 0 {
        file.insert(0, MODE_RAW);
    } else {
        file.truncate(file.len() - TRAILER_LEN);
        file.insert(0, MODE_SEAL);
    }
    file
}
