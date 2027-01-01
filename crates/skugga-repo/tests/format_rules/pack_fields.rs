//! The fields of a pack file.

use skugga_format::blob::BlobType;
use skugga_format::header::HEADER_LEN;

use super::common::fixture::CHUNK_SIZE;
use super::common::fixture::gpt_builder::put;
use super::pack_samples::{Record, pack, pack_ends, records};
use super::probe::{Field, Layout, Place};
use super::samples::Sample;
use super::values::Valid;

/// A frame of blocks that each repeat one byte, of `14 - 2 * (blocks - 1)` and twice 2 bytes. It
/// gives 14 bytes, and each block takes 4.
fn frame(stored_len: usize) -> Vec<u8> {
    const RAW: usize = 14;
    let blocks = stored_len.saturating_sub(6).div_ceil(4).max(1);
    let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x20, RAW as u8];
    for block in 0..blocks {
        let is_last = block == blocks - 1;
        let len = if is_last {
            RAW.saturating_sub(2 * block)
        } else {
            2
        };
        frame.extend([(len << 3) as u8 | 2 | u8::from(is_last), 0, 0, 7]);
    }
    frame.resize(stored_len, 0);
    frame
}

/// A pack of one blob with these raw bytes, stored raw if that is no larger.
fn pack_of(blob_type: BlobType, raw_len: u64) -> Vec<u8> {
    const MAP_LIMIT: u64 = 2 << 20;
    let raw = vec![7; raw_len.clamp(1, MAP_LIMIT) as usize];
    let mut record = Record::new(blob_type, &raw);
    record.raw_len = raw_len as u32;
    pack(&[record])
}

/// Gives the only record this type, and the id that fits it if there is one.
fn set_type(content: &mut Vec<u8>, code: u64) {
    let blob_type = if code == 2 {
        BlobType::Map
    } else {
        BlobType::Data
    };
    let mut record = Record::new(blob_type, &[7; 1000]);
    record.blob_type = code as u8;
    *content = pack(&[record]);
}

/// Gives the second record this encoding, and the stored bytes that fit it.
fn set_encoding(content: &mut Vec<u8>, encoding: u64) {
    let [data, mut map] = records();
    map.encoding = encoding as u8;
    if encoding == 0 {
        map.stored = vec![7; 1000];
    }
    *content = pack(&[data, map]);
}

/// Stores 14 bytes as a frame of this length.
fn set_frame_len(content: &mut Vec<u8>, len: u64) {
    let mut record = Record::new(BlobType::Data, &[7; 14]);
    record.encoding = 1;
    record.stored = frame(len.min(4096) as usize);
    *content = pack(&[record]);
}

fn lengths(places: &[Place; 2]) -> [Field; 2] {
    let raw = |blob_type, max| {
        let change = move |content: &mut Vec<u8>, len| *content = pack_of(blob_type, len);
        places[0].is(Valid::range(1, max)).by(change)
    };
    let raw = vec![
        raw(BlobType::Data, CHUNK_SIZE.into()),
        raw(BlobType::Map, 2 << 20),
    ];
    let mut stored: Vec<_> = places.iter().map(|it| it.is(Valid::Current)).collect();
    // One block makes a frame of 10 bytes, two one of 14, which is also the raw length.
    stored.push(places[0].one_of(&[10, 14]).by(set_frame_len));
    let raw_text = "1 to the chunk size for data, 1 to 2 MiB for a map [B2]";
    let stored_text = "1 to the raw length, and equal to it if the encoding is raw [B3]";
    [
        Field::new((8, 4), "Raw length", raw_text, raw),
        Field::new((12, 4), "Stored length", stored_text, stored),
    ]
}

pub fn blob_record() -> Layout {
    let second = HEADER_LEN + 48 + records()[0].stored.len().next_multiple_of(8);
    let places = [HEADER_LEN, second].map(|start| Place::of(Sample::Pack, start));
    let blob_type = vec![places[0].one_of(&[1, 2]).by(set_type)];
    let encoding = vec![places[1].one_of(&[0, 1]).by(set_encoding)];
    let id = "That of the uncompressed bytes (section 5) [B4]";
    let [raw_len, stored_len] = lengths(&places);
    Layout {
        name: "Blob record header",
        fields: vec![
            Field::current((0, 4), "Magic", "`BLOB` [B1]", &places),
            Field::new((4, 1), "Type", "1 data, 2 map", blob_type),
            Field::new((5, 1), "Encoding", "0 raw, 1 zstd", encoding),
            Field::reserved((6, 2), &places),
            raw_len,
            stored_len,
            Field::current((16, 32), "Id", id, &places),
        ],
    }
}

/// Both entries, which are between the records and the hashed part of the footer.
pub fn directory_entry() -> Layout {
    let end = Sample::Pack.content().len() - 24;
    let places = [2, 1].map(|from_end| Place::of(Sample::Pack, end - from_end * 48));
    let same = "That of the record";
    let offset = "64 for the first, and the end of the record before it for each other [P1]";
    Layout {
        name: "Directory entry",
        fields: vec![
            Field::current((0, 32), "Id", same, &places),
            Field::current((32, 4), "Offset of the blob record", offset, &places),
            Field::current((36, 4), "Stored length", same, &places),
            Field::current((40, 4), "Raw length", same, &places),
            Field::current((44, 1), "Type", same, &places),
            Field::current((45, 1), "Encoding", same, &places),
            Field::reserved((46, 2), &places),
        ],
    }
}

pub fn pack_footer() -> Layout {
    let place = Place::of(Sample::Pack, Sample::Pack.content().len() - 24);
    let places = std::slice::from_ref(&place);
    let file = [Place::in_file(Sample::Pack, 64)];
    let ends = Place::of(Sample::PackEnds, HEADER_LEN);
    // Each record takes up at least 56 bytes.
    let count = |content: &mut Vec<u8>, count| *content = pack_ends(count as u32, count * 56);
    let counts = vec![
        place.is(Valid::Current),
        ends.is(Valid::range(0, 1 << 20)).by(count),
    ];
    let overhead = 64 + 3 * 48 + 64;
    let len = move |content: &mut Vec<u8>, len: u64| match len.checked_sub(overhead) {
        Some(records) if len <= 1 << 40 => *content = pack_ends(3, records),
        _ => put(content, HEADER_LEN + 16, &len.to_le_bytes()),
    };
    let lens = vec![
        place.is(Valid::Current),
        ends.is(Valid::range(overhead, 1 << 30)).by(len),
    ];
    let directory = "Total file length - 64 - 48 x entry count [P3]";
    let count_text = "0 to 2^20 [P4], as many as there are";
    let len_text = "That of the file [P5], at most 1 GiB [P6]";
    let hash = "BLAKE3 of file header, directory and footer bytes 0 to 23 [P7]";
    Layout {
        name: "Pack footer",
        fields: vec![
            Field::current((0, 8), "Directory offset", directory, places),
            Field::new((8, 4), "Directory entry count", count_text, counts),
            Field::reserved((12, 4), places),
            Field::new((16, 8), "Total file length", len_text, lens),
            Field::current((24, 32), "Hash", hash, &file),
            Field::current((56, 8), "End marker", "`SKUGPKE1` [P8]", &file),
        ],
    }
}
