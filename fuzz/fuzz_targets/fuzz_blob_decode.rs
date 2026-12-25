//! Decodes blob records. In mode 0 the input is the record itself. In mode 1 it is the blob
//! type, the declared raw length, the id and the zstd bytes, from which a record with matching
//! stored length and padding is built. With bit 7, the input is the blob type, a change and the
//! content: its own record is built, changed and checked for the exact result.
#![no_main]

mod common;

use imgtool_format::blob::{Blob, BlobRecord, BlobType, RECORD_HEADER_LEN};
use imgtool_format::config::ChunkSize;
use libfuzzer_sys::fuzz_target;

const ZSTD: u8 = 1;
/// Outside the bits of the chunk size.
const MODE_ROUND_TRIP: u8 = 0x80;
/// Positions of the raw and the stored length in a record.
const RAW_LEN: std::ops::Range<usize> = 8..12;
const STORED_LEN: std::ops::Range<usize> = 12..16;
/// A zstd frame without content, which the decoder alone would skip.
const EMPTY_FRAME: [u8; 9] = [0x28, 0xB5, 0x2F, 0xFD, 0x20, 0, 1, 0, 0];

fuzz_target!(|input: &[u8]| {
    let Some((&mode, bytes)) = input.split_first() else {
        return;
    };
    let chunk_size = common::chunk_size(mode >> 1);
    if mode & MODE_ROUND_TRIP != 0 {
        round_trip(bytes, chunk_size);
    } else if !common::fixes_checksum(mode) {
        decode(mode, bytes, chunk_size);
    } else if let Some(record) = zstd_record(bytes) {
        decode(mode, &record, chunk_size);
    }
});

fn zstd_record(input: &[u8]) -> Option<Vec<u8>> {
    let (&blob_type, rest) = input.split_first()?;
    let (raw_len, rest) = rest.split_first_chunk::<4>()?;
    let (id, stored) = rest.split_first_chunk::<32>()?;
    let mut record = b"BLOB".to_vec();
    record.extend_from_slice(&[blob_type, ZSTD, 0, 0]);
    record.extend_from_slice(raw_len);
    record.extend_from_slice(&u32::try_from(stored.len()).ok()?.to_le_bytes());
    record.extend_from_slice(id);
    record.extend_from_slice(stored);
    record.resize(record.len().next_multiple_of(8), 0);
    Some(record)
}

fn decode(mode: u8, bytes: &[u8], chunk_size: ChunkSize) {
    let Ok(record) = BlobRecord::parse(bytes, chunk_size) else {
        return;
    };
    let info = *record.info();
    let mut encoded = Vec::new();
    record.write_to(&mut encoded);
    assert_eq!(encoded, bytes[..encoded.len()]);
    let Ok(raw) = record.decode() else {
        return;
    };
    common::accepted(mode);
    assert_eq!(raw.len(), info.raw_len as usize);
    let blob = Blob::new(info.blob_type, &raw, chunk_size).expect("within the limits");
    assert_eq!(blob.id(), info.id);
}

/// Only the record as written gives the content back.
fn round_trip(input: &[u8], chunk_size: ChunkSize) {
    let [blob_type, change, raw @ ..] = input else {
        return;
    };
    let blob_type = match blob_type & 1 {
        0 => BlobType::Data,
        _ => BlobType::Map,
    };
    let Ok(blob) = Blob::new(blob_type, raw, chunk_size) else {
        return;
    };
    let mut record = Vec::new();
    blob.compress().write_to(&mut record);
    let decoded = |record: &[u8]| BlobRecord::parse(record, chunk_size)?.decode();
    assert_eq!(decoded(&record).as_deref(), Ok(raw));

    let zstd = record[5] == ZSTD;
    match change % 3 {
        0 => add_to(&mut record, RAW_LEN, 1),
        1 => add_to(&mut record, RAW_LEN, u32::MAX),
        _ if zstd => append_frame(&mut record),
        _ => return,
    }
    assert!(decoded(&record).is_err());
}

fn add_to(record: &mut [u8], field: std::ops::Range<usize>, delta: u32) {
    let value = u32::from_le_bytes(record[field.clone()].try_into().expect("4 bytes"));
    record[field].copy_from_slice(&value.wrapping_add(delta).to_le_bytes());
}

fn append_frame(record: &mut Vec<u8>) {
    let stored = u32::from_le_bytes(record[STORED_LEN].try_into().expect("4 bytes"));
    record.truncate(RECORD_HEADER_LEN + stored as usize);
    record.extend_from_slice(&EMPTY_FRAME);
    add_to(record, STORED_LEN, EMPTY_FRAME.len() as u32);
    record.resize(record.len().next_multiple_of(8), 0);
}
