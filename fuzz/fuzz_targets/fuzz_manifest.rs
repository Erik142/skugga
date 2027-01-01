//! Parses arbitrary bytes as a manifest, as the whole file or without its trailer.
//!
//! With bit 7 of the mode, the checksums of the partition tables in its raw extents are
//! corrected first, which the parser compares before it looks at the rest of the disk.
#![no_main]

mod common;
#[path = "common/gpt.rs"]
mod gpt;

use libfuzzer_sys::fuzz_target;
use skugga_format::header::{HEADER_LEN, TRAILER_LEN, seal};
use skugga_format::manifest::Manifest;

const KNOWN_TAGS: [u16; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
const DISK_TAG: u16 = 2;
const RAW_EXTENT_TAG: u16 = 3;
/// Of a section: tag, flags, reserved bytes and length.
const SECTION_HEADER_LEN: usize = 16;
/// Of a raw extent: its position, length and role, before its bytes.
const EXTENT_HEADER_LEN: usize = 16;

/// Where the body of the section at `at` is, or `None` if `payload` ends before.
fn section(payload: &[u8], at: usize) -> Option<(u16, std::ops::Range<usize>)> {
    let header: &[u8; SECTION_HEADER_LEN] = payload.get(at..)?.first_chunk()?;
    let tag = u16::from_le_bytes([header[0], header[1]]);
    let len = u64::from_le_bytes(*header.last_chunk().expect("16 bytes"));
    let start = at + SECTION_HEADER_LEN;
    let end = start.checked_add(usize::try_from(len).ok()?)?;
    (end <= payload.len()).then_some((tag, start..end))
}

/// `payload` are the sections of a manifest. The disk section comes before the raw extents.
fn fix_tables(payload: &mut [u8]) {
    let mut sector_size = 512;
    let mut at = 0;
    while let Some((tag, body)) = section(payload, at) {
        at = body.end.next_multiple_of(8);
        let body = &mut payload[body];
        if tag == DISK_TAG && body.starts_with(&4096_u32.to_le_bytes()) {
            sector_size = 4096;
        }
        if tag == RAW_EXTENT_TAG && body.len() >= EXTENT_HEADER_LEN {
            let (header, bytes) = body.split_at_mut(EXTENT_HEADER_LEN);
            let offset = u64::from_le_bytes(*header.first_chunk().expect("16 bytes"));
            gpt::fix_checksums(bytes, offset, sector_size);
        }
    }
}

/// The input of the sealed-file targets, with the tables corrected before the trailer.
fn manifest_input(input: &[u8]) -> Option<(u8, Vec<u8>)> {
    let (&mode, bytes) = input.split_first()?;
    if mode & common::MODE_FIX_TABLES == 0 {
        return common::sealed_input(input);
    }
    let mut file = bytes.to_vec();
    // A file with a trailer keeps it, unless it gets a new one.
    let sealed = !common::fixes_checksum(mode);
    let end = file
        .len()
        .saturating_sub(if sealed { TRAILER_LEN } else { 0 });
    if let Some(payload) = file.get_mut(HEADER_LEN..end) {
        fix_tables(payload);
    }
    if common::fixes_checksum(mode) {
        seal(&mut file);
    }
    Some((mode, file))
}

fuzz_target!(|input: &[u8]| {
    let Some((mode, file)) = manifest_input(input) else {
        return;
    };
    let Some((repository, backup)) = common::header_ids(&file) else {
        return;
    };
    let chunk_size = common::chunk_size((mode & !common::MODE_FIX_TABLES) >> 1);
    let parse = |file: &[u8]| Manifest::parse(file, repository, backup, chunk_size);
    let Ok(manifest) = parse(&file) else {
        return;
    };
    common::accepted(mode);
    let content = manifest.content();
    for unreadable in &content.unreadable {
        let mut streams = content.streams.iter();
        let stream = streams.find(|stream| stream.index == unreadable.stream_index);
        let stream = stream.expect("ranges belong to a stream");
        assert!((1..=stream.len).contains(&unreadable.total_len()));
    }
    if let Some(failed) = &content.failed_writers {
        assert!((1..=64).contains(&failed.recorded.len()));
        assert!(failed.total as usize >= failed.recorded.len());
    }
    let encoded = manifest.encode();
    if common::check_encoding(&file, &KNOWN_TAGS, &encoded) {
        assert_eq!(parse(&encoded), Ok(manifest));
    }
});
