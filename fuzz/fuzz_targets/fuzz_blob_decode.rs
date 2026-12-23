//! Decodes blob records. In mode 0 the input is the record itself. In mode 1 it is the blob
//! type, the declared raw length, the id and the zstd bytes, from which a record with matching
//! stored length and padding is built.
#![no_main]

mod common;

use imgtool_format::blob::{Blob, BlobRecord};
use imgtool_format::config::ChunkSize;
use libfuzzer_sys::fuzz_target;

const ZSTD: u8 = 1;

fuzz_target!(|input: &[u8]| {
    let Some((&mode, bytes)) = input.split_first() else {
        return;
    };
    let chunk_size = common::chunk_size(mode >> 1);
    if !common::fixes_checksum(mode) {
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
