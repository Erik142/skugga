//! Backup manifests (format.md section 8).
//!
//! The partition tables in the raw extents of a disk are parsed and compared with the streams,
//! for writing and reading alike. A restore can rely on it.

mod check;
mod codes;
mod decode;
mod encode;
mod writers;

pub use check::{MAX_PHYSICAL_SECTOR_SIZE, NOT_STORED_UNIT};
pub use codes::{
    Consistency, Encryption, ExtentRole, FileSystem, OmitReason, PartitionStyle, SourceKind,
    StreamContent,
};
pub use writers::{FailedWriter, FailedWriters};

use std::ops::Range;

use crate::FormatError;
use crate::blob::BlobId;
use crate::config::ChunkSize;
use crate::header::{self, FileHeader, FileKind, ObjectId};
use crate::region_map::{AllocationUnit, RegionMap, RegionShape, region_len};
use crate::section::{self, SectionSpec};

/// Largest accepted manifest file.
pub const MAX_MANIFEST_LEN: usize = 64 << 20;
/// Counts unknown sections too.
const MAX_SECTIONS: usize = 512;

const INFO: SectionSpec = spec(1, true, false);
const DISK: SectionSpec = spec(2, true, false);
const RAW_EXTENT: SectionSpec = spec(3, true, true);
const STREAM: SectionSpec = spec(4, true, true);
const OMITTED: SectionSpec = spec(5, false, true);
const STATISTICS: SectionSpec = spec(6, false, false);
const FAILED_WRITERS: SectionSpec = spec(7, false, false);
/// Critical, so that no program presents a disk with holes as complete.
const UNREADABLE: SectionSpec = spec(8, true, true);
/// In file order.
const SECTIONS: [SectionSpec; 8] = [
    INFO,
    DISK,
    RAW_EXTENT,
    STREAM,
    OMITTED,
    STATISTICS,
    FAILED_WRITERS,
    UNREADABLE,
];

const fn spec(tag: u16, critical: bool, repeatable: bool) -> SectionSpec {
    SectionSpec {
        tag,
        critical,
        repeatable,
    }
}

/// A GUID in its on-disk GPT byte order.
pub type Guid = [u8; 16];

/// Everything a manifest records about a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestContent {
    pub info: BackupInfo,
    pub disk: Disk,
    /// One of each role. The tables in them are valid and agree with `disk` and `streams`.
    pub raw_extents: Vec<RawExtent>,
    /// One per partition: 1 to 128, by ascending index, inside the disk and without
    /// overlap.
    pub streams: Vec<Stream>,
    /// At most one per stream, by ascending stream index.
    pub omitted: Vec<OmittedRanges>,
    pub statistics: Option<Statistics>,
    /// Only for a disk, and only if a writer failed.
    pub failed_writers: Option<FailedWriters>,
    /// At most one per stream, by ascending stream index.
    pub unreadable: Vec<UnreadableRanges>,
}

/// Each string may have up to 1 KiB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupInfo {
    /// Unix seconds.
    pub created: u64,
    pub source: SourceKind,
    pub tool_version: String,
    pub host: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    /// 512 or 4096.
    pub logical_sector_size: u32,
    /// A power of two from the logical one to 1 MiB. Equals the logical one if it is not known.
    pub physical_sector_size: u32,
    pub total_sectors: u64,
    pub partition_style: PartitionStyle,
    pub guid: Guid,
    /// The number of streams.
    pub partition_count: u32,
}

/// Bytes of the partition table, kept verbatim. Up to 1 MiB.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawExtent {
    /// In bytes from the start of the disk.
    pub offset: u64,
    pub role: ExtentRole,
    pub bytes: Vec<u8>,
}

/// One partition.
///
/// If its content is not stored, the fields that describe the content are fixed: an unknown file
/// system, an allocation unit of 4096 bytes, no serial number, and an unknown encryption, or none
/// if the partition is Microsoft reserved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    pub index: u32,
    /// Position in the entry array, from 1.
    pub partition_number: u32,
    pub type_guid: Guid,
    pub partition_guid: Guid,
    pub attributes: u64,
    pub first_lba: u64,
    /// In bytes: a multiple of the logical sector size, up to 64 TiB.
    pub len: u64,
    /// Not smaller than the logical sector size.
    pub allocation_unit: AllocationUnit,
    pub content: StreamContent,
    pub consistency: Consistency,
    pub encryption: Encryption,
    pub file_system: FileSystem,
    /// UTF-16LE as in the partition table, which does not guarantee valid text.
    pub name: [u8; 72],
    pub volume_serial: u64,
    /// The map blob of each region in order; empty if the content is not stored.
    pub map_ids: Vec<BlobId>,
}

impl Stream {
    /// What the map of a region must describe, or `None` after the end of the stream.
    pub fn region_shape(&self, region: usize, chunk_size: ChunkSize) -> Option<RegionShape> {
        let region_len = region_len(chunk_size);
        let start = u64::try_from(region).ok()?.checked_mul(region_len)?;
        let len = self.len.checked_sub(start)?.min(region_len);
        let shape = RegionShape::new(chunk_size, self.allocation_unit, len).ok()?;
        Some(match self.content {
            StreamContent::AllSectors => shape.with_all_units_used(),
            StreamContent::UsedUnits | StreamContent::NotStored => shape,
        })
    }
}

/// Used ranges of one stream that were left out. Its region maps have them as unused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmittedRanges {
    /// Of a stream of used units.
    pub stream_index: u32,
    /// Ascending and without overlap.
    pub ranges: Vec<OmittedRange>,
}

/// In bytes from the start of the stream. Whole allocation units, of which only the last one of
/// the stream may be short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OmittedRange {
    pub offset: u64,
    /// Not 0.
    pub len: u64,
    pub reason: OmitReason,
}

/// Parts of one stored stream that could not be read from the source. The backup has zeros there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableRanges {
    pub stream_index: u32,
    /// At least one, ascending, with a gap between any two.
    pub ranges: Vec<UnreadableRange>,
}

impl UnreadableRanges {
    /// In bytes.
    pub fn total_len(&self) -> u64 {
        // They do not overlap inside a stream, so the sum cannot overflow.
        self.ranges.iter().map(|range| range.len).sum()
    }
}

/// In bytes from the start of the stream, both multiples of the logical sector size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnreadableRange {
    pub offset: u64,
    /// Not 0.
    pub len: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Statistics {
    /// Used bytes in the source.
    pub used: u64,
    /// Bytes not stored before, uncompressed and as stored.
    pub new_raw: u64,
    pub new_stored: u64,
    pub duration_ms: u64,
}

/// A manifest whose content keeps all rules of the format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    header: FileHeader,
    content: ManifestContent,
}

impl Manifest {
    pub fn new(
        repository_id: ObjectId,
        backup_id: ObjectId,
        content: ManifestContent,
        chunk_size: ChunkSize,
    ) -> Result<Self, FormatError> {
        let refuse = |detail| FormatError::InvalidArgument { detail };
        check::content(&content, chunk_size).map_err(refuse)?;
        let header = FileHeader::new(repository_id, backup_id);
        let manifest = Self { header, content };
        if manifest.encode().len() > MAX_MANIFEST_LEN {
            return Err(refuse("manifest is larger than the limit"));
        }
        Ok(manifest)
    }

    /// Higher than this version writes if the file comes from a newer program.
    pub const fn minor_version(&self) -> u16 {
        self.header.minor_version
    }

    pub const fn backup_id(&self) -> ObjectId {
        self.header.object_id
    }

    pub const fn content(&self) -> &ManifestContent {
        &self.content
    }

    /// The complete file.
    pub fn encode(&self) -> Vec<u8> {
        let mut file = self.header.encode(FileKind::Manifest).to_vec();
        let content = &self.content;
        let mut write = |spec, body: Vec<u8>| section::write_section(&mut file, spec, &body);
        write(&INFO, encode::info(&content.info));
        write(&DISK, encode::disk(&content.disk));
        for extent in &content.raw_extents {
            write(&RAW_EXTENT, encode::raw_extent(extent));
        }
        for stream in &content.streams {
            write(&STREAM, encode::stream(stream));
        }
        for omitted in &content.omitted {
            write(&OMITTED, encode::omitted(omitted));
        }
        if let Some(statistics) = &content.statistics {
            write(&STATISTICS, encode::statistics(statistics));
        }
        if let Some(writers) = &content.failed_writers {
            write(&FAILED_WRITERS, encode::failed_writers(writers));
        }
        for unreadable in &content.unreadable {
            write(&UNREADABLE, encode::unreadable(unreadable));
        }
        header::seal(&mut file);
        file
    }

    /// Parses a complete file, which must be the manifest of this backup in this repository.
    pub fn parse(
        file: &[u8],
        repository_id: ObjectId,
        backup_id: ObjectId,
        chunk_size: ChunkSize,
    ) -> Result<Self, FormatError> {
        let (header, payload) = header::parse_sealed(file, FileKind::Manifest, MAX_MANIFEST_LEN)?;
        header.expect_ids(repository_id, backup_id)?;
        let content = header.judge(Self::parse_content(payload, chunk_size))?;
        Ok(Self { header, content })
    }

    /// Parses the content of the map of a region of one of these streams. A map has no version of
    /// its own, so it is judged by the one of the manifest.
    pub fn parse_map(
        &self,
        raw: &[u8],
        (stream, region): (&Stream, usize),
        chunk_size: ChunkSize,
    ) -> Result<RegionMap, FormatError> {
        let shape =
            stream
                .region_shape(region, chunk_size)
                .ok_or(FormatError::InvalidArgument {
                    detail: "the stream does not have this region",
                })?;
        let map = self.header.judge(RegionMap::parse(raw, &shape))?;
        self.check_omitted(&map, (stream, region), chunk_size)?;
        Ok(map)
    }

    /// Checks that the map of a region has all units as unused that were left out.
    /// [`parse_map`](Self::parse_map) does it too. This is for a map that was parsed for another
    /// region of the same length, allocation unit and content.
    pub fn check_omitted(
        &self,
        map: &RegionMap,
        (stream, region): (&Stream, usize),
        chunk_size: ChunkSize,
    ) -> Result<(), FormatError> {
        let mut omitted = self.omitted_in(stream, region, chunk_size);
        let is_used = omitted.any(|bytes| map.is_any_used(&bytes));
        let detail = "region map marks an omitted range as used";
        let checked = is_used.then_some(Err(FormatError::corrupt(detail)));
        self.header.judge(checked.unwrap_or(Ok(())))
    }

    /// A hash of what was left out of a region of one of these streams. It is the same for all
    /// regions from which nothing was.
    pub fn omitted_digest(
        &self,
        (stream, region): (&Stream, usize),
        chunk_size: ChunkSize,
    ) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        for bytes in self.omitted_in(stream, region, chunk_size) {
            hasher.update(&bytes.start.to_le_bytes());
            hasher.update(&bytes.end.to_le_bytes());
        }
        hasher.finalize().into()
    }

    /// What was left out of a region of one of these streams, in bytes from the start of the
    /// region.
    fn omitted_in(
        &self,
        stream: &Stream,
        region: usize,
        chunk_size: ChunkSize,
    ) -> impl Iterator<Item = Range<u64>> {
        let start = (region as u64).saturating_mul(region_len(chunk_size));
        let end = start.saturating_add(region_len(chunk_size));
        let mut lists = self.content.omitted.iter();
        let list = lists.find(|list| list.stream_index == stream.index);
        let ranges = list.map_or(&[][..], |list| &list.ranges);
        // They ascend without overlap. There can be millions, and as many regions.
        let first = ranges.partition_point(|range| range.offset + range.len <= start);
        let ranges = ranges[first..].iter();
        ranges
            .take_while(move |range| range.offset < end)
            .map(move |range| {
                let range_end = (range.offset + range.len).min(end);
                range.offset.max(start) - start..range_end - start
            })
    }

    fn parse_content(
        payload: &[u8],
        chunk_size: ChunkSize,
    ) -> Result<ManifestContent, FormatError> {
        let sections = section::parse_sections(payload, &SECTIONS, MAX_SECTIONS)?;
        let content = decode::content(&sections)?;
        check::content(&content, chunk_size).map_err(FormatError::corrupt)?;
        Ok(content)
    }
}

#[cfg(test)]
mod tests;
