//! Rules a manifest must keep beyond the types of its fields, for writing and reading alike.

use super::{
    BackupInfo, Consistency, Disk, MAX_MANIFEST_LEN, ManifestContent, OmittedRanges,
    PartitionStyle, RawExtent, SourceKind, Stream, StreamContent,
};
use crate::config::ChunkSize;
use crate::region_map::region_len;

const MAX_RAW_EXTENTS: usize = 2;
const MAX_RAW_EXTENT_LEN: usize = 1 << 20;
const MAX_STREAMS: usize = 128;
const MAX_STREAM_LEN: u64 = 64 << 40;
const MAX_STRING_LEN: usize = 1024;

type Check = Result<(), &'static str>;

pub(super) fn content(content: &ManifestContent, chunk_size: ChunkSize) -> Check {
    let disk = &content.disk;
    require(
        matches!(disk.logical_sector_size, 512 | 4096),
        "logical sector size is neither 512 nor 4096",
    )?;
    let disk_len = disk
        .total_sectors
        .checked_mul(disk.logical_sector_size.into())
        .ok_or("disk size overflows")?;

    strings(&content.info)?;
    source_kind(content)?;
    consistency(content)?;
    raw_extents(&content.raw_extents, disk_len)?;
    for stream in &content.streams {
        stream_size(stream, disk, chunk_size)?;
    }
    stream_list(&content.streams, disk, disk_len)?;
    omitted(&content.omitted, &content.streams)
}

fn strings(info: &BackupInfo) -> Check {
    let strings = [&info.tool_version, &info.host, &info.label];
    require(
        strings.iter().all(|string| string.len() <= MAX_STRING_LEN),
        "string is longer than 1 KiB",
    )
}

/// A volume backup has neither a partition table nor partition numbers; a disk has both.
fn source_kind(content: &ManifestContent) -> Check {
    let is_volume = content.info.source == SourceKind::Volume;
    require(
        (content.disk.partition_style == PartitionStyle::None) == is_volume,
        "partition style does not match the source kind",
    )?;
    let mut streams = content.streams.iter();
    require(
        streams.all(|stream| (stream.partition_number == 0) == is_volume),
        "partition number does not match the source kind",
    )
}

/// Every stored stream of an image file has the consistency that only image files have.
fn consistency(content: &ManifestContent) -> Check {
    let is_image = content.info.source == SourceKind::ImageFile;
    let mut streams = content.streams.iter();
    require(
        streams.all(|stream| match stream.consistency {
            Consistency::UnchangedFile => is_image,
            Consistency::NotApplicable
            | Consistency::Vss
            | Consistency::Locked
            | Consistency::StableRead => !is_image || stream.content == StreamContent::NotStored,
        }),
        "consistency does not match the source kind",
    )
}

fn raw_extents(extents: &[RawExtent], disk_len: u64) -> Check {
    require(extents.len() <= MAX_RAW_EXTENTS, "too many raw extents")?;
    for extent in extents {
        require(
            extent.bytes.len() <= MAX_RAW_EXTENT_LEN,
            "raw extent is larger than 1 MiB",
        )?;
        require(
            is_inside(extent.offset, extent.bytes.len() as u64, disk_len),
            "raw extent is outside the disk",
        )?;
    }
    Ok(())
}

fn stream_size(stream: &Stream, disk: &Disk, chunk_size: ChunkSize) -> Check {
    require(stream.len <= MAX_STREAM_LEN, "stream is longer than 64 TiB")?;
    require(
        stream.len.is_multiple_of(disk.logical_sector_size.into()),
        "stream length is not a multiple of the sector size",
    )?;
    let regions = match stream.content {
        StreamContent::AllSectors | StreamContent::UsedUnits => {
            stream.len.div_ceil(region_len(chunk_size))
        }
        StreamContent::NotStored => 0,
    };
    require(
        stream.map_ids.len() as u64 == regions,
        "stream has the wrong number of regions",
    )
}

/// Checks number, order and position of streams whose sizes are valid.
fn stream_list(streams: &[Stream], disk: &Disk, disk_len: u64) -> Check {
    require(
        (1..=MAX_STREAMS).contains(&streams.len()),
        "number of streams is not from 1 to 128",
    )?;
    require(
        streams.is_sorted_by(|a, b| a.index < b.index),
        "streams are not in ascending order",
    )?;

    let mut ranges = Vec::with_capacity(streams.len());
    for stream in streams {
        let start = stream
            .first_lba
            .checked_mul(disk.logical_sector_size.into())
            .filter(|&start| is_inside(start, stream.len, disk_len))
            .ok_or("stream is outside the disk")?;
        ranges.push(start..start + stream.len);
    }
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    require(
        ranges.is_sorted_by(|a, b| a.end <= b.start),
        "streams overlap",
    )
}

fn omitted(omitted: &[OmittedRanges], streams: &[Stream]) -> Check {
    require(
        omitted.is_sorted_by(|a, b| a.stream_index < b.stream_index),
        "omitted ranges are repeated or not in ascending order",
    )?;
    for OmittedRanges {
        stream_index,
        ranges,
    } in omitted
    {
        // Keeps the count far below 2^32, which encoding relies on.
        require(ranges.len() < MAX_MANIFEST_LEN, "too many omitted ranges")?;
        let stream = streams
            .iter()
            .find(|stream| stream.index == *stream_index)
            .ok_or("omitted ranges belong to no stream")?;
        require(
            ranges
                .iter()
                .all(|range| is_inside(range.offset, range.len, stream.len)),
            "omitted range is outside its stream",
        )?;
    }
    Ok(())
}

fn is_inside(offset: u64, len: u64, total: u64) -> bool {
    offset.checked_add(len).is_some_and(|end| end <= total)
}

const fn require(condition: bool, detail: &'static str) -> Check {
    if condition { Ok(()) } else { Err(detail) }
}
