//! Blob identity, compression and records (format.md sections 5 and 6).

use std::borrow::Cow;
use std::fmt;

use crate::FormatError;
use crate::bytes::{Reader, write_hex};
use crate::config::ChunkSize;

/// Largest uncompressed region map.
pub const MAX_MAP_LEN: u32 = 2 << 20;
/// Length of the header of a blob record.
pub const RECORD_HEADER_LEN: usize = 48;
/// Records are padded to a multiple of this.
const RECORD_ALIGNMENT: u32 = 8;
const RECORD_MAGIC: &[u8; 4] = b"BLOB";
/// A choice of the writer; readers accept any level.
const COMPRESSION_LEVEL: i32 = 3;

/// Content-derived identity of a blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlobId([u8; 32]);

impl BlobId {
    /// Wraps the 32 bytes stored in a file.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The bytes as stored in a file.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn compute(blob_type: BlobType, raw: &[u8]) -> Self {
        Self(blake3::derive_key(blob_type.context(), raw))
    }
}

impl fmt::Display for BlobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0)
    }
}

/// What a blob contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlobType {
    /// A chunk of disk content.
    Data,
    /// A region map.
    Map,
}

impl BlobType {
    const fn context(self) -> &'static str {
        match self {
            Self::Data => "imgtool format v1 data chunk",
            Self::Map => "imgtool format v1 region map",
        }
    }

    /// The largest content a blob of this type can have.
    pub const fn max_raw_len(self, chunk_size: ChunkSize) -> u32 {
        match self {
            Self::Data => chunk_size.bytes(),
            Self::Map => MAX_MAP_LEN,
        }
    }

    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Data => 1,
            Self::Map => 2,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Result<Self, FormatError> {
        match code {
            1 => Ok(Self::Data),
            2 => Ok(Self::Map),
            _ => Err(FormatError::corrupt("unknown blob type")),
        }
    }
}

/// How the bytes of a blob are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Encoding {
    Raw,
    Zstd,
}

impl Encoding {
    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Raw => 0,
            Self::Zstd => 1,
        }
    }

    pub(crate) const fn from_code(code: u8) -> Result<Self, FormatError> {
        match code {
            0 => Ok(Self::Raw),
            1 => Ok(Self::Zstd),
            _ => Err(FormatError::corrupt("unknown blob encoding")),
        }
    }
}

/// The description of a stored blob, found in its record and in directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobInfo {
    pub blob_type: BlobType,
    pub encoding: Encoding,
    pub raw_len: u32,
    pub stored_len: u32,
    pub id: BlobId,
}

impl BlobInfo {
    /// Length of the whole record: header, stored bytes and padding.
    pub const fn record_len(&self) -> u64 {
        let len = RECORD_HEADER_LEN as u64 + self.stored_len as u64;
        len.next_multiple_of(RECORD_ALIGNMENT as u64)
    }

    /// Checks the lengths, which decide how much memory a reader allocates.
    pub(crate) fn check(&self, chunk_size: ChunkSize) -> Result<(), FormatError> {
        let max_raw_len = self.blob_type.max_raw_len(chunk_size);
        let stored_len_fits = match self.encoding {
            Encoding::Raw => self.stored_len == self.raw_len,
            Encoding::Zstd => (1..=self.raw_len).contains(&self.stored_len),
        };
        if !(1..=max_raw_len).contains(&self.raw_len) || !stored_len_fits {
            return Err(FormatError::corrupt("blob length is outside the limits"));
        }
        Ok(())
    }

    fn encode_header(&self) -> [u8; RECORD_HEADER_LEN] {
        let mut bytes = [0; RECORD_HEADER_LEN];
        bytes[..4].copy_from_slice(RECORD_MAGIC);
        bytes[4] = self.blob_type.code();
        bytes[5] = self.encoding.code();
        bytes[8..12].copy_from_slice(&self.raw_len.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.stored_len.to_le_bytes());
        bytes[16..].copy_from_slice(self.id.as_bytes());
        bytes
    }

    fn parse_header(reader: &mut Reader<'_>) -> Result<Self, FormatError> {
        if reader.array()? != *RECORD_MAGIC {
            return Err(FormatError::corrupt("blob record is missing"));
        }
        let blob_type = BlobType::from_code(reader.u8()?)?;
        let encoding = Encoding::from_code(reader.u8()?)?;
        reader.zeros(2)?;
        Ok(Self {
            blob_type,
            encoding,
            raw_len: reader.u32()?,
            stored_len: reader.u32()?,
            id: BlobId(reader.array()?),
        })
    }
}

/// Uncompressed content together with its id.
///
/// The id is known before compression, so that a blob that is already stored need not be
/// compressed.
#[derive(Debug, Clone, Copy)]
pub struct Blob<'a> {
    blob_type: BlobType,
    raw: &'a [u8],
    raw_len: u32,
    id: BlobId,
}

impl<'a> Blob<'a> {
    /// Refuses empty content and content above the limit for its type.
    pub fn new(
        blob_type: BlobType,
        raw: &'a [u8],
        chunk_size: ChunkSize,
    ) -> Result<Self, FormatError> {
        let limits = 1..=blob_type.max_raw_len(chunk_size);
        let raw_len = u32::try_from(raw.len())
            .ok()
            .filter(|len| limits.contains(len))
            .ok_or(FormatError::InvalidArgument {
                detail: "blob is empty or larger than the limit",
            })?;
        Ok(Self {
            blob_type,
            raw,
            raw_len,
            id: BlobId::compute(blob_type, raw),
        })
    }

    pub const fn id(&self) -> BlobId {
        self.id
    }

    /// Compresses the content, or keeps it as it is if that does not make it smaller.
    pub fn compress(&self) -> BlobRecord<'a> {
        let (encoding, stored_len, stored) = match self.smaller_zstd() {
            Some((len, bytes)) => (Encoding::Zstd, len, Cow::Owned(bytes)),
            None => (Encoding::Raw, self.raw_len, Cow::Borrowed(self.raw)),
        };
        let info = BlobInfo {
            blob_type: self.blob_type,
            encoding,
            raw_len: self.raw_len,
            stored_len,
            id: self.id,
        };
        BlobRecord { info, stored }
    }

    /// Like [`compress`](Self::compress), but the result can be handed to another thread.
    pub fn compress_owned(&self) -> CompressedBlob {
        let BlobRecord { info, stored } = self.compress();
        let stored = Cow::Owned(stored.into_owned());
        CompressedBlob(BlobRecord { info, stored })
    }

    /// Storing raw is always valid, so a failure of the compressor is not an error.
    fn smaller_zstd(&self) -> Option<(u32, Vec<u8>)> {
        let bytes = zstd::bulk::compress(self.raw, COMPRESSION_LEVEL).ok()?;
        let len = u32::try_from(bytes.len()).ok()?;
        (len < self.raw_len).then_some((len, bytes))
    }
}

/// A record that owns its bytes and is known to match its id, because only
/// [`Blob::compress_owned`] creates one. A parsed [`BlobRecord`] gives no such guarantee.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressedBlob(BlobRecord<'static>);

impl CompressedBlob {
    pub const fn info(&self) -> &BlobInfo {
        self.0.info()
    }

    pub fn into_record(self) -> BlobRecord<'static> {
        self.0
    }
}

/// A blob as stored in a pack. Its lengths are within the limits; its content is only verified
/// by [`decode`](Self::decode).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobRecord<'a> {
    info: BlobInfo,
    stored: Cow<'a, [u8]>,
}

impl<'a> BlobRecord<'a> {
    /// Parses the record at the start of `bytes`, which may continue after it.
    pub fn parse(bytes: &'a [u8], chunk_size: ChunkSize) -> Result<Self, FormatError> {
        let mut reader = Reader::new(bytes);
        let info = BlobInfo::parse_header(&mut reader)?;
        info.check(chunk_size)?;
        let stored = reader.take(info.stored_len as usize)?;
        let padding = info.stored_len.next_multiple_of(RECORD_ALIGNMENT) - info.stored_len;
        reader.zeros(padding as usize)?;
        Ok(Self {
            info,
            stored: Cow::Borrowed(stored),
        })
    }

    pub const fn info(&self) -> &BlobInfo {
        &self.info
    }

    /// Appends the whole record.
    pub fn write_to(&self, out: &mut Vec<u8>) {
        let end = out.len() + self.info.record_len() as usize;
        out.extend_from_slice(&self.info.encode_header());
        out.extend_from_slice(&self.stored);
        out.resize(end, 0);
    }

    /// Returns the content after checking that it has the id in the record.
    pub fn decode(&self) -> Result<Vec<u8>, FormatError> {
        let raw = match self.info.encoding {
            Encoding::Raw => self.stored.to_vec(),
            Encoding::Zstd => decompress(&self.stored, self.info.raw_len as usize)?,
        };
        if BlobId::compute(self.info.blob_type, &raw) != self.info.id {
            return Err(FormatError::corrupt("blob content does not match its id"));
        }
        Ok(raw)
    }
}

/// Decompresses exactly one frame into exactly `raw_len` bytes. The caller has limited `raw_len`.
fn decompress(stored: &[u8], raw_len: usize) -> Result<Vec<u8>, FormatError> {
    // The decoder itself would accept several frames and skip frames without content.
    if zstd::zstd_safe::find_frame_compressed_size(stored) != Ok(stored.len()) {
        return Err(FormatError::corrupt("blob is not a single zstd frame"));
    }
    // A slice, unlike a vector's spare capacity, cannot be larger than requested.
    let mut raw = vec![0; raw_len];
    match zstd::bulk::decompress_to_buffer(stored, &mut raw[..]) {
        Ok(len) if len == raw_len => Ok(raw),
        _ => Err(FormatError::corrupt(
            "zstd frame is damaged or has the wrong length",
        )),
    }
}

#[cfg(test)]
mod tests;
