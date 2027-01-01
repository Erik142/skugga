//! Pack files (format.md section 6).
//!
//! A pack is written front to back: [`PackBuilder`] appends to a buffer that the caller writes
//! out and may empty after every call. It is read in parts: [`PackOutline`] needs the header
//! and the footer, then the directory; [`PackEntry::decode_blob`] needs one record.

use std::ops::Range;

use crate::FormatError;
use crate::blob::{BlobId, BlobInfo, BlobRecord, BlobType, Encoding};
use crate::bytes::Reader;
use crate::config::{ChunkSize, MAX_PACK_SIZE};
use crate::header::{FileHeader, FileKind, HEADER_LEN};

/// Length of the footer that ends a pack.
pub const FOOTER_LEN: usize = 64;
/// Length of one directory entry.
pub const DIRECTORY_ENTRY_LEN: usize = 48;
/// Largest number of blobs in a pack.
pub const MAX_PACK_BLOBS: usize = 1 << 20;

/// The part of the footer that its hash covers.
const HASHED_FOOTER_LEN: usize = 24;
const FOOTER_MAGIC: &[u8; 8] = b"SKUGPKE1";
const PACK_TOO_LARGE: &str = "pack is above 1 GiB";
const TOO_MANY_BLOBS: &str = "pack has too many blobs";

/// Where a pack holds a blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackEntry {
    /// Position of the blob record in the pack.
    pub offset: u32,
    pub info: BlobInfo,
}

impl PackEntry {
    /// Returns the content of this blob from the bytes at its offset. They may continue after
    /// the record, which is [`BlobInfo::record_len`] long.
    pub fn decode_blob(&self, bytes: &[u8], chunk_size: ChunkSize) -> Result<Vec<u8>, FormatError> {
        let record = BlobRecord::parse(bytes, chunk_size)?;
        if *record.info() != self.info {
            return Err(FormatError::corrupt(
                "blob record differs from its directory entry",
            ));
        }
        record.decode()
    }

    pub(crate) fn encode(&self) -> [u8; DIRECTORY_ENTRY_LEN] {
        let mut bytes = [0; DIRECTORY_ENTRY_LEN];
        bytes[..32].copy_from_slice(self.info.id.as_bytes());
        bytes[32..36].copy_from_slice(&self.offset.to_le_bytes());
        bytes[36..40].copy_from_slice(&self.info.stored_len.to_le_bytes());
        bytes[40..44].copy_from_slice(&self.info.raw_len.to_le_bytes());
        bytes[44] = self.info.blob_type.code();
        bytes[45] = self.info.encoding.code();
        bytes
    }

    fn parse(
        bytes: &[u8; DIRECTORY_ENTRY_LEN],
        chunk_size: ChunkSize,
    ) -> Result<Self, FormatError> {
        let mut reader = Reader::new(bytes);
        let id = BlobId::from_bytes(reader.array()?);
        let offset = reader.u32()?;
        let stored_len = reader.u32()?;
        let raw_len = reader.u32()?;
        let info = BlobInfo {
            blob_type: BlobType::from_code(reader.u8()?)?,
            encoding: Encoding::from_code(reader.u8()?)?,
            raw_len,
            stored_len,
            id,
        };
        reader.zeros(2)?;
        info.check(chunk_size)?;
        Ok(Self { offset, info })
    }
}

/// Where the records end and the directory starts in a pack of the given size.
pub(crate) fn records_end(file_len: u64, blob_count: u32) -> Result<u64, FormatError> {
    if file_len > u64::from(MAX_PACK_SIZE) {
        return Err(FormatError::corrupt(PACK_TOO_LARGE));
    }
    if blob_count as usize > MAX_PACK_BLOBS {
        return Err(FormatError::corrupt(TOO_MANY_BLOBS));
    }
    file_len
        .checked_sub(tail_len(blob_count as usize))
        .filter(|&end| end >= HEADER_LEN as u64)
        .ok_or(FormatError::corrupt("pack is too short for its directory"))
}

/// Length of directory and footer.
const fn tail_len(blob_count: usize) -> u64 {
    (blob_count * DIRECTORY_ENTRY_LEN + FOOTER_LEN) as u64
}

/// Parses the directory entries of one pack. Its records must fill the space between the header
/// and `records_end` in the order of the entries, so none can overlap or leave the pack.
pub(crate) fn parse_entries(
    directory: &[u8],
    records_end: u64,
    chunk_size: ChunkSize,
) -> Result<Vec<PackEntry>, FormatError> {
    let (rows, []) = directory.as_chunks() else {
        return Err(FormatError::corrupt("directory has the wrong length"));
    };
    let mut entries = Vec::with_capacity(rows.len());
    let mut end = HEADER_LEN as u64;
    for row in rows {
        let entry = PackEntry::parse(row, chunk_size)?;
        if u64::from(entry.offset) != end {
            return Err(FormatError::corrupt("blob records are not contiguous"));
        }
        end += entry.info.record_len();
        entries.push(entry);
    }
    if end != records_end {
        return Err(FormatError::corrupt(
            "blob records do not end at the directory",
        ));
    }
    Ok(entries)
}

/// Lays out a new pack.
#[derive(Debug)]
pub struct PackBuilder {
    header: FileHeader,
    entries: Vec<PackEntry>,
}

impl PackBuilder {
    /// Appends the file header to `out`.
    pub fn start(header: FileHeader, out: &mut Vec<u8>) -> Self {
        out.extend_from_slice(&header.encode(FileKind::Pack));
        Self {
            header,
            entries: Vec::new(),
        }
    }

    /// Length of the file if it were finished now.
    pub fn file_len(&self) -> u64 {
        end_of(&self.entries) + tail_len(self.entries.len())
    }

    /// Whether the pack stays within the limits of the format with this record.
    pub fn has_room_for(&self, record: &BlobRecord<'_>) -> bool {
        let added = record.info().record_len() + DIRECTORY_ENTRY_LEN as u64;
        self.entries.len() < MAX_PACK_BLOBS && self.file_len() + added <= u64::from(MAX_PACK_SIZE)
    }

    /// Appends a record to `out`. Fails, changing nothing, if there is no room for it.
    pub fn append(
        &mut self,
        record: &BlobRecord<'_>,
        out: &mut Vec<u8>,
    ) -> Result<(), FormatError> {
        let offset = u32::try_from(end_of(&self.entries))
            .ok()
            .filter(|_| self.has_room_for(record))
            .ok_or(FormatError::InvalidArgument {
                detail: "pack is full",
            })?;
        record.write_to(out);
        self.entries.push(PackEntry {
            offset,
            info: *record.info(),
        });
        Ok(())
    }

    /// Appends directory and footer to `out` and returns the directory entries.
    pub fn finish(self, out: &mut Vec<u8>) -> Vec<PackEntry> {
        out.extend_from_slice(&encode_tail(&self.header, &self.entries));
        self.entries
    }
}

/// Where the record of the last entry ends.
fn end_of(entries: &[PackEntry]) -> u64 {
    entries.last().map_or(HEADER_LEN as u64, |entry| {
        u64::from(entry.offset) + entry.info.record_len()
    })
}

/// The directory and footer of a pack with these entries, of which there are at most
/// [`MAX_PACK_BLOBS`].
pub fn encode_tail(header: &FileHeader, entries: &[PackEntry]) -> Vec<u8> {
    let directory_offset = end_of(entries);
    let file_len = directory_offset + tail_len(entries.len());
    let mut tail = Vec::with_capacity(entries.len() * DIRECTORY_ENTRY_LEN + FOOTER_LEN);
    for entry in entries {
        tail.extend_from_slice(&entry.encode());
    }
    tail.extend_from_slice(&directory_offset.to_le_bytes());
    tail.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    tail.extend_from_slice(&[0; 4]);
    tail.extend_from_slice(&file_len.to_le_bytes());
    let hash = metadata_hash(&[&header.encode(FileKind::Pack), &tail]);
    tail.extend_from_slice(&hash);
    tail.extend_from_slice(FOOTER_MAGIC);
    tail
}

/// The hash in the footer, over file header, directory and the start of the footer.
fn metadata_hash(parts: &[&[u8]]) -> [u8; blake3::OUT_LEN] {
    let mut hasher = blake3::Hasher::new();
    for part in parts {
        hasher.update(part);
    }
    *hasher.finalize().as_bytes()
}

/// Header and footer of a pack, which say where to find the directory.
#[derive(Debug, Clone)]
pub struct PackOutline {
    header: FileHeader,
    directory: Range<u64>,
    header_bytes: [u8; HEADER_LEN],
    hashed_footer: [u8; HASHED_FOOTER_LEN],
    hash: [u8; blake3::OUT_LEN],
    /// Why the header cannot be read, which counts only if the hash over it is right.
    refusal: Option<FormatError>,
}

impl PackOutline {
    /// Takes the first and the last bytes of a pack of `file_len` bytes.
    ///
    /// A header of another format is refused by [`entries`](Self::entries), after the hash, if
    /// the footer is one of this format: a flipped bit looks the same as a newer format.
    pub fn parse(
        header_bytes: &[u8; HEADER_LEN],
        footer: &[u8; FOOTER_LEN],
        file_len: u64,
    ) -> Result<Self, FormatError> {
        let (header, refusal) = FileHeader::read(header_bytes, FileKind::Pack)?;
        let mut reader = Reader::new(footer);
        let hashed_footer = reader.array()?;
        let hash = reader.array()?;
        if reader.array()? != *FOOTER_MAGIC {
            // A newer format may have another footer.
            return Err(refusal.unwrap_or(FormatError::corrupt("end marker is missing")));
        }

        let mut reader = Reader::new(&hashed_footer);
        let directory_offset = reader.u64()?;
        let blob_count = reader.u32()?;
        reader.zeros(4)?;
        if reader.u64()? != file_len {
            return Err(FormatError::corrupt("pack has the wrong length"));
        }
        if directory_offset != records_end(file_len, blob_count)? {
            return Err(FormatError::corrupt("directory is not before the footer"));
        }
        Ok(Self {
            header,
            directory: directory_offset..file_len - FOOTER_LEN as u64,
            header_bytes: *header_bytes,
            hashed_footer,
            hash,
            refusal,
        })
    }

    /// Not verified until [`entries`](Self::entries) has succeeded.
    pub const fn header(&self) -> &FileHeader {
        &self.header
    }

    /// The bytes of the file that [`entries`](Self::entries) needs.
    pub fn directory_range(&self) -> Range<u64> {
        self.directory.clone()
    }

    /// Whether header, directory and footer are as they were written, whoever wrote them.
    pub fn is_intact(&self, directory: &[u8]) -> bool {
        metadata_hash(&[&self.header_bytes, directory, &self.hashed_footer]) == self.hash
    }

    /// Verifies header, directory and footer, and returns the directory entries.
    pub fn entries(
        &self,
        directory: &[u8],
        chunk_size: ChunkSize,
    ) -> Result<Vec<PackEntry>, FormatError> {
        if !self.is_intact(directory) {
            return Err(FormatError::corrupt("checksum does not match"));
        }
        if let Some(refusal) = self.refusal {
            return Err(refusal);
        }
        parse_entries(directory, self.directory.start, chunk_size)
    }
}

/// Finds blob records without footer and directory, by going from one record to the next.
///
/// Gives the offset and content of each record. Ends after the first error, which is also how
/// the walk ends if the bytes continue with something else, such as the directory.
#[derive(Debug, Clone)]
pub struct RecordWalk<'a> {
    pack: &'a [u8],
    chunk_size: ChunkSize,
    offset: usize,
    found: usize,
}

impl<'a> RecordWalk<'a> {
    /// `pack` starts with the file header and may end anywhere.
    pub fn new(pack: &'a [u8], chunk_size: ChunkSize) -> Result<Self, FormatError> {
        FileHeader::parse(pack, FileKind::Pack)?;
        if pack.len() > MAX_PACK_SIZE as usize {
            return Err(FormatError::corrupt(PACK_TOO_LARGE));
        }
        Ok(Self {
            pack,
            chunk_size,
            offset: HEADER_LEN,
            found: 0,
        })
    }

    fn read_record(&self) -> Result<BlobRecord<'a>, FormatError> {
        if self.found == MAX_PACK_BLOBS {
            return Err(FormatError::corrupt(TOO_MANY_BLOBS));
        }
        BlobRecord::parse(&self.pack[self.offset..], self.chunk_size)
    }
}

impl<'a> Iterator for RecordWalk<'a> {
    type Item = Result<(u32, BlobRecord<'a>), FormatError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset >= self.pack.len() {
            return None;
        }
        let result = self.read_record();
        // `new` limits the length of the pack, and so every offset, to 1 GiB.
        let offset = self.offset as u32;
        match &result {
            Ok(record) => {
                self.offset += record.info().record_len() as usize;
                self.found += 1;
            }
            Err(_) => self.offset = self.pack.len(),
        }
        Some(result.map(|record| (offset, record)))
    }
}
