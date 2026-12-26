//! The header that starts every repository file and the trailer that ends most of them
//! (format.md section 3).

use std::fmt;

use crate::bytes::{Reader, write_hex};
use crate::{Feature, FormatError};

/// Length of the common file header.
pub const HEADER_LEN: usize = 64;
/// Length of the trailer of config, index, manifest and tombstone files.
pub const TRAILER_LEN: usize = 40;

const MAJOR_VERSION: u16 = 1;
const MINOR_VERSION: u16 = 0;
const CRYPTO_NONE: u16 = 0;
const TRAILER_MAGIC: &[u8; 8] = b"SKUGEND1";

/// The kind of a repository file, identified by its magic bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Config,
    Pack,
    Index,
    Manifest,
    Tombstone,
}

impl FileKind {
    const fn magic(self) -> &'static [u8; 8] {
        match self {
            Self::Config => b"SKUGCONF",
            Self::Pack => b"SKUGPACK",
            Self::Index => b"SKUGINDX",
            Self::Manifest => b"SKUGMANI",
            Self::Tombstone => b"SKUGTOMB",
        }
    }
}

/// Random 128-bit identity of a repository or of one of its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId([u8; 16]);

impl ObjectId {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Parses the form used in file names: exactly 32 lowercase hex digits.
    pub fn from_hex(text: &str) -> Option<Self> {
        let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
            return None;
        };
        let pairs: &[[u8; 2]; 16] = pairs.try_into().ok()?;
        let mut id = [0; 16];
        for (byte, &[high, low]) in id.iter_mut().zip(pairs) {
            *byte = hex_digit(high)? << 4 | hex_digit(low)?;
        }
        Some(Self(id))
    }
}

const fn hex_digit(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0)
    }
}

/// The variable fields of the common file header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileHeader {
    /// Higher than this version writes if the file comes from a newer program.
    pub minor_version: u16,
    /// Kept as read, including unknown bits.
    pub compatible_flags: u32,
    pub repository_id: ObjectId,
    pub object_id: ObjectId,
}

impl FileHeader {
    /// A header as written by this version.
    pub const fn new(repository_id: ObjectId, object_id: ObjectId) -> Self {
        Self {
            minor_version: MINOR_VERSION,
            compatible_flags: 0,
            repository_id,
            object_id,
        }
    }

    pub fn encode(&self, kind: FileKind) -> [u8; HEADER_LEN] {
        let mut bytes = [0; HEADER_LEN];
        bytes[..8].copy_from_slice(kind.magic());
        bytes[8..10].copy_from_slice(&MAJOR_VERSION.to_le_bytes());
        bytes[10..12].copy_from_slice(&self.minor_version.to_le_bytes());
        bytes[12..16].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        bytes[16..32].copy_from_slice(self.repository_id.as_bytes());
        bytes[32..48].copy_from_slice(self.object_id.as_bytes());
        bytes[48..50].copy_from_slice(&CRYPTO_NONE.to_le_bytes());
        bytes[56..60].copy_from_slice(&self.compatible_flags.to_le_bytes());
        bytes
    }

    /// Parses the header at the start of `file`.
    ///
    /// Everything that decides whether this version may read the file is judged first, so a
    /// newer format is reported as unsupported and not as damaged. Bytes that a checksum covers
    /// should be verified before, because a flipped bit looks the same.
    pub fn parse(file: &[u8], kind: FileKind) -> Result<Self, FormatError> {
        match Self::read(file, kind)? {
            (header, None) => Ok(header),
            (_, Some(refusal)) => Err(refusal),
        }
    }

    /// Like [`parse`](Self::parse), but gives the header together with the reason to refuse it,
    /// for a caller that has yet to verify a checksum over these bytes. Fails at once if there
    /// is no header to give.
    pub(crate) fn read(
        file: &[u8],
        kind: FileKind,
    ) -> Result<(Self, Option<FormatError>), FormatError> {
        let mut reader = Reader::new(file);
        if reader.array()? != *kind.magic() {
            return Err(FormatError::corrupt("wrong magic bytes"));
        }
        let major_version = reader.u16()?;
        let newer = (major_version != MAJOR_VERSION).then_some(FormatError::Unsupported {
            what: Feature::MajorVersion(major_version),
        });
        match Self::read_fields(&mut reader) {
            Ok((header, refusal)) => Ok((header, newer.or(refusal))),
            Err(cut_off) => Err(newer.unwrap_or(cut_off)),
        }
    }

    /// The fields after the major version.
    fn read_fields(reader: &mut Reader<'_>) -> Result<(Self, Option<FormatError>), FormatError> {
        let minor_version = reader.u16()?;
        let header_len = reader.u32()?;
        let repository_id = ObjectId(reader.array()?);
        let object_id = ObjectId(reader.array()?);
        let crypto_suite = reader.u16()?;
        let reserved = reader.u16()?;
        let incompatible_flags = reader.u32()?;
        let compatible_flags = reader.u32()?;
        let last_reserved = reader.u32()?;

        let refusal = if let Err(unreadable) = check_readable(incompatible_flags, crypto_suite) {
            Some(unreadable)
        } else if header_len != HEADER_LEN as u32 {
            Some(FormatError::corrupt("wrong header length"))
        } else if reserved != 0 || last_reserved != 0 {
            Some(FormatError::corrupt("reserved header field is not zero"))
        } else {
            None
        };
        let header = Self {
            minor_version,
            compatible_flags,
            repository_id,
            object_id,
        };
        Ok((header, refusal))
    }

    /// What reading the payload of this file gave, once its checksum is known to be right. A
    /// newer minor version may add values that this one does not know, so such a file is not
    /// damaged if its payload cannot be read.
    pub(crate) fn judge<T>(&self, payload: Result<T, FormatError>) -> Result<T, FormatError> {
        match payload {
            Err(FormatError::Corrupt { .. }) if self.minor_version > MINOR_VERSION => {
                let what = Feature::MinorVersion(self.minor_version);
                Err(FormatError::Unsupported { what })
            }
            other => other,
        }
    }

    /// Checks that the file belongs to the repository and is the object its name says.
    pub fn expect_ids(
        &self,
        repository_id: ObjectId,
        object_id: ObjectId,
    ) -> Result<(), FormatError> {
        if self.repository_id != repository_id {
            return Err(FormatError::corrupt("file belongs to another repository"));
        }
        if self.object_id != object_id {
            return Err(FormatError::corrupt("object id does not match the file"));
        }
        Ok(())
    }
}

/// Refuses features that change how the rest of the file must be read. This version knows none.
fn check_readable(incompatible_flags: u32, crypto_suite: u16) -> Result<(), FormatError> {
    let what = if incompatible_flags != 0 {
        Feature::IncompatibleFlags(incompatible_flags)
    } else if crypto_suite != CRYPTO_NONE {
        Feature::ReservedValue {
            field: "crypto suite",
            value: crypto_suite.into(),
        }
    } else {
        return Ok(());
    };
    Err(FormatError::Unsupported { what })
}

/// Ends a file by appending the trailer over everything written so far.
pub fn seal(file: &mut Vec<u8>) {
    let hash = blake3::hash(file);
    file.extend_from_slice(hash.as_bytes());
    file.extend_from_slice(TRAILER_MAGIC);
}

/// Checks size, header and trailer of a whole file and returns the header and the payload
/// between header and trailer.
///
/// If the file ends with the end marker of this version, its hash is judged first, so that a
/// flipped bit in the header is reported as damage and not as a newer format. A file with
/// another ending is unsupported if its header says so.
pub fn parse_sealed(
    file: &[u8],
    kind: FileKind,
    max_len: usize,
) -> Result<(FileHeader, &[u8]), FormatError> {
    if file.len() > max_len {
        return Err(FormatError::corrupt("file is larger than the limit"));
    }
    let Some((content, hash)) = split_trailer(file) else {
        FileHeader::parse(file, kind)?;
        return Err(FormatError::corrupt("end marker is missing"));
    };
    if blake3::hash(content).as_bytes() != hash {
        return Err(FormatError::corrupt("checksum does not match"));
    }
    let header = FileHeader::parse(content, kind)?;
    let payload = content
        .get(HEADER_LEN..)
        .ok_or(FormatError::corrupt("file is too short"))?;
    Ok((header, payload))
}

/// Returns the content and the hash of a file that ends with the end marker.
fn split_trailer(file: &[u8]) -> Option<(&[u8], &[u8])> {
    let (content, trailer) = file.split_last_chunk::<TRAILER_LEN>()?;
    let (hash, magic) = trailer.split_at(blake3::OUT_LEN);
    (magic == TRAILER_MAGIC).then_some((content, hash))
}

#[cfg(test)]
mod tests;
