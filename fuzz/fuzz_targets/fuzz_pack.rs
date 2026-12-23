//! Reads arbitrary bytes as a pack: footer and directory, then the records, and also by walking
//! from record to record. The fix mode first makes the footer's length and hash match.
#![no_main]

mod common;

use imgtool_format::config::ChunkSize;
use imgtool_format::header::HEADER_LEN;
use imgtool_format::pack::{FOOTER_LEN, PackOutline, RecordWalk, encode_tail};
use libfuzzer_sys::fuzz_target;

/// Bytes at the start of the footer that its hash covers.
const HASHED_FOOTER_LEN: usize = 24;

fuzz_target!(|input: &[u8]| {
    let Some((&mode, bytes)) = input.split_first() else {
        return;
    };
    let mut pack = bytes.to_vec();
    if common::fixes_checksum(mode) {
        fix_footer(&mut pack);
    }
    let chunk_size = common::chunk_size(mode >> 1);
    walk(&pack, chunk_size);
    read(mode, &pack, chunk_size);
});

fn fix_footer(pack: &mut [u8]) {
    let Some(footer_at) = pack.len().checked_sub(FOOTER_LEN) else {
        return;
    };
    if footer_at < HEADER_LEN {
        return;
    }
    let len = pack.len() as u64;
    pack[footer_at + 16..footer_at + HASHED_FOOTER_LEN].copy_from_slice(&len.to_le_bytes());
    pack[len as usize - 8..].copy_from_slice(b"IMGTPKE1");
    let directory_at = u64::from_le_bytes(*pack[footer_at..].first_chunk().expect("in the footer"));
    let Some(directory_at) = usize::try_from(directory_at)
        .ok()
        .filter(|at| (HEADER_LEN..=footer_at).contains(at))
    else {
        return;
    };
    let mut hasher = blake3::Hasher::new();
    hasher.update(&pack[..HEADER_LEN]);
    hasher.update(&pack[directory_at..footer_at + HASHED_FOOTER_LEN]);
    let hash = hasher.finalize();
    pack[footer_at + HASHED_FOOTER_LEN..][..blake3::OUT_LEN].copy_from_slice(hash.as_bytes());
}

fn walk(pack: &[u8], chunk_size: ChunkSize) {
    let Ok(records) = RecordWalk::new(pack, chunk_size) else {
        return;
    };
    for (offset, record) in records.map_while(Result::ok) {
        let mut encoded = Vec::new();
        record.write_to(&mut encoded);
        assert_eq!(encoded, pack[offset as usize..][..encoded.len()]);
        let _ = record.decode();
    }
}

fn read(mode: u8, pack: &[u8], chunk_size: ChunkSize) {
    let (Some(header), Some(footer)) = (pack.first_chunk(), pack.last_chunk()) else {
        return;
    };
    let Ok(outline) = PackOutline::parse(header, footer, pack.len() as u64) else {
        return;
    };
    let range = outline.directory_range();
    let tail_at = range.start as usize;
    let Ok(entries) = outline.entries(&pack[tail_at..range.end as usize], chunk_size) else {
        return;
    };
    common::accepted(mode);
    assert_eq!(encode_tail(outline.header(), &entries), pack[tail_at..]);
    for entry in &entries {
        let _ = entry.decode_blob(&pack[entry.offset as usize..], chunk_size);
    }
}
