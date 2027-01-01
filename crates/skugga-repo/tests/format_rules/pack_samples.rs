//! Packs that need not be valid.

use skugga_format::FormatError;
use skugga_format::blob::{Blob, BlobType, RECORD_HEADER_LEN};
use skugga_format::config::ChunkSize;
use skugga_format::header::{FileHeader, FileKind, HEADER_LEN, seal};
use skugga_format::pack::{DIRECTORY_ENTRY_LEN, FOOTER_LEN, PackOutline};

use super::common::fixture::noise;
use super::edit::read_u32;
use super::samples::{OBJECT, REPOSITORY, chunk_size};

/// The part of a footer before the hash.
pub const HASHED_FOOTER: usize = 24;

/// A blob record that need not be valid.
#[derive(Debug, Clone)]
pub struct Record {
    pub blob_type: u8,
    pub encoding: u8,
    pub raw_len: u32,
    pub id: [u8; 32],
    pub stored: Vec<u8>,
}

impl Record {
    /// Stores the bytes raw if that is no larger.
    pub fn new(blob_type: BlobType, raw: &[u8]) -> Self {
        let largest = ChunkSize::new(4 << 20).unwrap();
        let record = Blob::new(blob_type, raw, largest).unwrap().compress();
        let info = *record.info();
        let mut bytes = Vec::new();
        record.write_to(&mut bytes);
        let stored = bytes[RECORD_HEADER_LEN..][..info.stored_len as usize].to_vec();
        Self {
            blob_type: bytes[4],
            encoding: bytes[5],
            raw_len: info.raw_len,
            id: *info.id.as_bytes(),
            stored,
        }
    }

    fn lens(&self) -> [[u8; 4]; 2] {
        [self.raw_len, self.stored.len() as u32].map(u32::to_le_bytes)
    }
}

pub fn records() -> [Record; 2] {
    [
        Record::new(BlobType::Data, &noise(1, 100)),
        Record::new(BlobType::Map, &[7; 1000]),
    ]
}

pub fn pack(records: &[Record]) -> Vec<u8> {
    let header = FileHeader::new(REPOSITORY, OBJECT);
    let mut pack = header.encode(FileKind::Pack).to_vec();
    let mut directory = Vec::new();
    for record in records {
        let [raw_len, stored_len] = record.lens();
        let codes = [record.blob_type, record.encoding, 0, 0];
        let offset = (pack.len() as u32).to_le_bytes();
        directory.extend([&record.id[..], &offset, &stored_len, &raw_len, &codes].concat());
        pack.extend([&b"BLOB"[..], &codes, &raw_len, &stored_len, &record.id].concat());
        pack.extend(&record.stored);
        pack.resize(pack.len().next_multiple_of(8), 0);
    }
    let directory_offset = pack.len() as u64;
    pack.extend(directory);
    let len = pack.len() + FOOTER_LEN;
    pack.extend(footer(directory_offset, records.len() as u32, len as u64));
    pack
}

/// Directory offset, entry count and file length.
fn footer(directory: u64, count: u32, len: u64) -> Vec<u8> {
    let parts = [&directory.to_le_bytes()[..], &count.to_le_bytes(), &[0; 4]];
    [&parts.concat()[..], &len.to_le_bytes()].concat()
}

/// Header and footer of a pack with this many blobs and bytes of records.
pub fn pack_ends(count: u32, records: u64) -> Vec<u8> {
    let header = FileHeader::new(REPOSITORY, OBJECT).encode(FileKind::Pack);
    let directory = HEADER_LEN as u64 + records;
    let len = directory + u64::from(count) * DIRECTORY_ENTRY_LEN as u64 + FOOTER_LEN as u64;
    [&header[..], &footer(directory, count, len)].concat()
}

/// Adds the hash over header, directory and the start of the footer, and the end marker.
pub fn seal_pack(content: &mut Vec<u8>) {
    let footer = content.len() - HASHED_FOOTER;
    let count = read_u32(content, footer + 8) as usize;
    let directory = count.saturating_mul(DIRECTORY_ENTRY_LEN);
    let start = footer.saturating_sub(directory).max(HEADER_LEN);
    // The trailer of other files starts with the same hash of what is before it.
    let mut hashed = [&content[..HEADER_LEN], &content[start..]].concat();
    let len = hashed.len();
    seal(&mut hashed);
    content.extend(&hashed[len..len + 32]);
    content.extend(b"SKUGPKE1");
}

pub fn read_pack(file: &[u8], with_records: bool) -> Result<(), FormatError> {
    let (header, footer) = (file.first_chunk().unwrap(), file.last_chunk().unwrap());
    let outline = PackOutline::parse(header, footer, file.len() as u64)?;
    let range = outline.directory_range();
    let directory = &file[range.start as usize..range.end as usize];
    let entries = outline.entries(directory, chunk_size())?;
    outline.header().expect_ids(REPOSITORY, OBJECT)?;
    if with_records {
        let mut entries = entries.into_iter();
        entries.try_for_each(|entry| {
            let record = &file[entry.offset as usize..];
            entry.decode_blob(record, chunk_size()).map(drop)
        })?;
    }
    Ok(())
}
