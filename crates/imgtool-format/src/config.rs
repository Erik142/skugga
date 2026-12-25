//! The repository configuration, `repo.cfg` (format.md section 4).

use crate::bytes::Reader;
use crate::header::{self, FileHeader, FileKind, ObjectId};
use crate::region_map::CHUNKS_PER_REGION;
use crate::section::{self, SectionSpec};
use crate::{Feature, FormatError};

/// Largest accepted `repo.cfg`.
pub const MAX_CONFIG_LEN: usize = 64 * 1024;
/// Largest pack file, and so the largest target size.
pub const MAX_PACK_SIZE: u32 = 1 << 30;
/// Target pack size unless the caller chooses another.
pub const DEFAULT_PACK_SIZE: u32 = 64 << 20;

const CONFIG_SECTION: SectionSpec = SectionSpec {
    tag: 100,
    critical: true,
    repeatable: false,
};
const CHUNKING_FIXED: u8 = 1;
const ID_KIND_BLAKE3: u8 = 1;
/// Content-defined chunking, or keyed BLAKE3 ids.
const RESERVED_CHOICE: u8 = 2;
const PACK_SIZE_TOO_LARGE: &str = "target pack size is above 1 GiB";

/// A chunk size the format allows: a power of two from 64 KiB to 4 MiB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkSize {
    log2: u8,
}

impl ChunkSize {
    pub const DEFAULT: Self = Self { log2: 18 };
    const LOG2_RANGE: std::ops::RangeInclusive<u8> = 16..=22;

    /// Accepts a size in bytes.
    pub fn new(bytes: u32) -> Result<Self, FormatError> {
        Self::LOG2_RANGE
            .map(|log2| Self { log2 })
            .find(|size| size.bytes() == bytes)
            .ok_or(FormatError::InvalidArgument {
                detail: "chunk size must be a power of two from 64 KiB to 4 MiB",
            })
    }

    pub const fn bytes(self) -> u32 {
        1 << self.log2
    }
}

/// The settings fixed when a repository is created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    header: FileHeader,
    chunk_size: ChunkSize,
    created: u64,
    target_pack_size: u32,
}

impl Config {
    /// `created` is in Unix seconds. A pack is closed once it reaches `target_pack_size`.
    pub fn new(
        repository_id: ObjectId,
        chunk_size: ChunkSize,
        created: u64,
        target_pack_size: u32,
    ) -> Result<Self, FormatError> {
        if target_pack_size > MAX_PACK_SIZE {
            return Err(FormatError::InvalidArgument {
                detail: PACK_SIZE_TOO_LARGE,
            });
        }
        Ok(Self {
            header: FileHeader::new(repository_id, repository_id),
            chunk_size,
            created,
            target_pack_size,
        })
    }

    pub const fn repository_id(&self) -> ObjectId {
        self.header.repository_id
    }

    /// Writing is only allowed if this is not above the version this program writes.
    pub const fn minor_version(&self) -> u16 {
        self.header.minor_version
    }

    pub const fn chunk_size(&self) -> ChunkSize {
        self.chunk_size
    }

    pub const fn created(&self) -> u64 {
        self.created
    }

    pub const fn target_pack_size(&self) -> u32 {
        self.target_pack_size
    }

    /// The complete file.
    pub fn encode(&self) -> Vec<u8> {
        let mut body = vec![CHUNKING_FIXED, self.chunk_size.log2, ID_KIND_BLAKE3, 0];
        body.extend_from_slice(&CHUNKS_PER_REGION.to_le_bytes());
        body.extend_from_slice(&self.created.to_le_bytes());
        body.extend_from_slice(&self.target_pack_size.to_le_bytes());
        body.extend_from_slice(&[0; 4]);

        let mut file = self.header.encode(FileKind::Config).to_vec();
        section::write_section(&mut file, &CONFIG_SECTION, &body);
        header::seal(&mut file);
        file
    }

    /// Parses a complete file.
    pub fn parse(file: &[u8]) -> Result<Self, FormatError> {
        let (header, payload) = header::parse_sealed(file, FileKind::Config, MAX_CONFIG_LEN)?;
        header.expect_ids(header.repository_id, header.repository_id)?;
        header.judge(Self::parse_payload(header, payload))
    }

    fn parse_payload(header: FileHeader, payload: &[u8]) -> Result<Self, FormatError> {
        // The file size already bounds the number of sections.
        let sections = section::parse_sections(payload, &[CONFIG_SECTION], usize::MAX)?;
        let [section] = sections[..] else {
            return Err(FormatError::corrupt("config section is missing"));
        };
        Self::parse_body(header, section.body)
    }

    fn parse_body(header: FileHeader, body: &[u8]) -> Result<Self, FormatError> {
        let mut reader = Reader::new(body);
        expect_choice("chunking", reader.u8()?, CHUNKING_FIXED)?;
        let log2 = reader.u8()?;
        expect_choice("id kind", reader.u8()?, ID_KIND_BLAKE3)?;
        reader.zeros(1)?;
        let chunks_per_region = reader.u32()?;
        let created = reader.u64()?;
        let target_pack_size = reader.u32()?;
        reader.zeros(4)?;

        if !ChunkSize::LOG2_RANGE.contains(&log2) {
            return Err(FormatError::corrupt("chunk size is outside the limits"));
        }
        if chunks_per_region != CHUNKS_PER_REGION {
            return Err(FormatError::corrupt("wrong number of chunks per region"));
        }
        if target_pack_size > MAX_PACK_SIZE {
            return Err(FormatError::corrupt(PACK_SIZE_TOO_LARGE));
        }
        if !reader.is_empty() {
            return Err(FormatError::corrupt("config section is too long"));
        }
        Ok(Self {
            header,
            chunk_size: ChunkSize { log2 },
            created,
            target_pack_size,
        })
    }
}

/// Checks a field that has one valid value and one reserved for a later version.
fn expect_choice(field: &'static str, value: u8, valid: u8) -> Result<(), FormatError> {
    if value == valid {
        return Ok(());
    }
    if value == RESERVED_CHOICE {
        let value = value.into();
        let what = Feature::ReservedValue { field, value };
        return Err(FormatError::Unsupported { what });
    }
    Err(FormatError::corrupt("config field has an unknown value"))
}

#[cfg(test)]
mod tests;
