//! Shared by the fuzz targets. The first input byte is the mode: bit 0 asks the target to add
//! the checksum, so that the fuzzer gets past it, and the other bits select the chunk size.
//!
//! The corpora are not committed. Before a run, seed them from the golden repository with
//! `cargo run --manifest-path fuzz/Cargo.toml --example seed_corpus`.

// Not every target uses every helper.
#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, Ordering};

use imgtool_format::config::ChunkSize;
use imgtool_format::header::{HEADER_LEN, ObjectId, TRAILER_LEN, seal};

const MODE_FIX: u8 = 1;
/// Asks `fuzz_manifest` to correct the checksums of the partition tables in the raw extents too.
/// Outside the bits of the chunk size that any target uses.
pub const MODE_FIX_TABLES: u8 = 0x80;

pub fn fixes_checksum(mode: u8) -> bool {
    mode & MODE_FIX != 0
}

/// 64 KiB for 0, which is what the golden repository uses, up to 4 MiB.
pub fn chunk_size(selector: u8) -> ChunkSize {
    ChunkSize::new((64 << 10) << (selector % 7)).expect("within the limits")
}

/// The mode and the file of a sealed-file target.
pub fn sealed_input(input: &[u8]) -> Option<(u8, Vec<u8>)> {
    let (&mode, bytes) = input.split_first()?;
    let mut file = bytes.to_vec();
    if fixes_checksum(mode) {
        seal(&mut file);
    }
    Some((mode, file))
}

/// The repository and object ids in the header, so that parsing gets past the id checks.
pub fn header_ids(file: &[u8]) -> Option<(ObjectId, ObjectId)> {
    let id = |at: usize| Some(ObjectId::from_bytes(*file.get(at..)?.first_chunk()?));
    Some((id(16)?, id(32)?))
}

/// Whether an accepted file has a section that the parser skipped.
fn has_unknown_section(file: &[u8], known: &[u16]) -> bool {
    let mut rest = &file[HEADER_LEN..file.len() - TRAILER_LEN];
    while let Some(header) = rest.first_chunk::<16>() {
        let tag = u16::from_le_bytes([header[0], header[1]]);
        if !known.contains(&tag) {
            return true;
        }
        let len = u64::from_le_bytes(*header.last_chunk().expect("16 bytes")) as usize;
        rest = &rest[16 + len.next_multiple_of(8)..];
    }
    false
}

/// Accepted input re-encodes to identical bytes, unless unknown sections were skipped: then the
/// encoding is shorter, and `true` asks the caller to check that it parses to the same value.
pub fn check_encoding(file: &[u8], known: &[u16], encoded: &[u8]) -> bool {
    let skipped = has_unknown_section(file, known);
    if skipped {
        assert!(encoded.len() < file.len());
    } else {
        assert_eq!(encoded, file);
    }
    skipped
}

/// Shows in the log that accepted input is reached: prints at 1, 2, 4, 8, ... per mode.
pub fn accepted(mode: u8) {
    static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
    let index = usize::from(mode & MODE_FIX) | usize::from(mode & MODE_FIX_TABLES != 0) << 1;
    let count = COUNTS[index].fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!("accepted mode {index}: {count}");
    }
}
