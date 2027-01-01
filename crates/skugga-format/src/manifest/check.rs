//! Rules a manifest must keep beyond the types of its fields, for writing and reading alike.

use super::{
    BackupInfo, Consistency, Disk, ExtentRole, MAX_MANIFEST_LEN, ManifestContent, OmittedRanges,
    PartitionStyle, RawExtent, SourceKind, Stream, StreamContent, UnreadableRange,
    UnreadableRanges, writers,
};
use crate::config::ChunkSize;
use crate::gpt::{
    DiskSize, Gpt, MAX_PARTITION_LEN, MAX_PARTITIONS, MAX_TABLE_LEN, Partition, SectorSize,
};
use crate::region_map::region_len;

const MAX_STRING_LEN: usize = 1024;

type Check = Result<(), &'static str>;

pub(super) fn content(content: &ManifestContent, chunk_size: ChunkSize) -> Check {
    let disk = &content.disk;
    let sector_size = SectorSize::new(disk.logical_sector_size)
        .ok_or("logical sector size is neither 512 nor 4096")?;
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
    omitted(&content.omitted, &content.streams)?;
    failed_writers(content)?;
    unreadable(&content.unreadable, &content.streams, disk)?;
    match disk.partition_style {
        PartitionStyle::None => require(
            content.raw_extents.is_empty(),
            "a volume has no raw extents",
        ),
        PartitionStyle::Gpt => {
            let len = disk_len;
            partition_table(content, DiskSize { sector_size, len })
        }
    }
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

/// Every stored stream of an image file has the consistency that only image files have. A stream
/// that is not stored has none.
fn consistency(content: &ManifestContent) -> Check {
    let is_image = content.info.source == SourceKind::ImageFile;
    for stream in &content.streams {
        match stream.content {
            StreamContent::NotStored => require(
                stream.consistency == Consistency::NotApplicable,
                "stream that is not stored has a consistency",
            )?,
            StreamContent::AllSectors | StreamContent::UsedUnits => require(
                (stream.consistency == Consistency::UnchangedFile) == is_image,
                "consistency does not match the source kind",
            )?,
        }
    }
    Ok(())
}

fn raw_extents(extents: &[RawExtent], disk_len: u64) -> Check {
    for extent in extents {
        require(
            extent.bytes.len() as u64 <= MAX_TABLE_LEN,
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
    require(
        stream.len <= MAX_PARTITION_LEN,
        "stream is longer than 64 TiB",
    )?;
    require(
        stream.len.is_multiple_of(disk.logical_sector_size.into()),
        "stream length is not a multiple of the sector size",
    )?;
    require(
        stream.allocation_unit.bytes() >= disk.logical_sector_size,
        "allocation unit is smaller than the logical sector size",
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
        (1..=MAX_PARTITIONS).contains(&streams.len()),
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

fn failed_writers(content: &ManifestContent) -> Check {
    let Some(failed) = &content.failed_writers else {
        return Ok(());
    };
    require(
        content.info.source == SourceKind::Disk,
        "failed writers belong to a source that is no disk",
    )?;
    writers::check(failed)
}

fn unreadable(unreadable: &[UnreadableRanges], streams: &[Stream], disk: &Disk) -> Check {
    require(
        unreadable.is_sorted_by(|a, b| a.stream_index < b.stream_index),
        "unreadable ranges are repeated or not in ascending order",
    )?;
    for UnreadableRanges {
        stream_index,
        ranges,
    } in unreadable
    {
        let stream = streams
            .iter()
            .find(|stream| stream.index == *stream_index)
            .ok_or("unreadable ranges belong to no stream")?;
        require(
            stream.content != StreamContent::NotStored,
            "unreadable ranges belong to a stream that is not stored",
        )?;
        unreadable_ranges(ranges, stream.len, disk.logical_sector_size.into())?;
    }
    Ok(())
}

fn unreadable_ranges(ranges: &[UnreadableRange], stream_len: u64, sector_size: u64) -> Check {
    require(!ranges.is_empty(), "list of unreadable ranges is empty")?;
    // Keeps the count far below 2^32, which encoding relies on.
    require(
        ranges.len() < MAX_MANIFEST_LEN,
        "too many unreadable ranges",
    )?;
    for range in ranges {
        require(range.len > 0, "unreadable range is empty")?;
        require(
            range.offset.is_multiple_of(sector_size) && range.len.is_multiple_of(sector_size),
            "unreadable range does not consist of whole sectors",
        )?;
        require(
            is_inside(range.offset, range.len, stream_len),
            "unreadable range is outside its stream",
        )?;
    }
    require(
        ranges.is_sorted_by(|a, b| a.offset + a.len < b.offset),
        "unreadable ranges overlap, touch or are not in ascending order",
    )
}

/// The tables in the raw extents are valid and say the same as the disk and the streams. As
/// they overlap no partition, the raw extents overlap no stream.
fn partition_table(content: &ManifestContent, size: DiskSize) -> Check {
    let extents = &content.raw_extents;
    let of_role = |role| extents.iter().find(|extent| extent.role == role);
    let (Some(primary), Some(backup), 2) = (
        of_role(ExtentRole::Primary),
        of_role(ExtentRole::Backup),
        extents.len(),
    ) else {
        return Err("a GPT disk needs one raw extent of each role");
    };
    let gpt = Gpt::parse(size, primary, backup).map_err(|error| error.detail())?;
    require(
        content.disk.guid == gpt.disk_guid,
        "disk GUID differs from the partition table",
    )?;
    require(
        content.disk.partition_count as usize == gpt.partitions.len(),
        "partition count differs from the partition table",
    )?;

    // Both by ascending number, which also finds a number that two streams share.
    let mut streams: Vec<_> = content.streams.iter().collect();
    streams.sort_unstable_by_key(|stream| stream.partition_number);
    let numbers = streams.iter().map(|stream| stream.partition_number);
    require(
        numbers.eq(gpt.partitions.iter().map(|entry| entry.number)),
        "partition numbers differ from the partition table",
    )?;
    let mut pairs = streams.into_iter().zip(&gpt.partitions);
    pairs.try_for_each(|(stream, entry)| table_entry(stream, entry))
}

fn table_entry(stream: &Stream, entry: &Partition) -> Check {
    require(
        stream.type_guid == entry.type_guid,
        "partition type differs from the partition table",
    )?;
    require(
        stream.partition_guid == entry.guid,
        "partition GUID differs from the partition table",
    )?;
    require(
        stream.attributes == entry.attributes,
        "partition attributes differ from the partition table",
    )?;
    require(
        stream.name == entry.name,
        "partition name differs from the partition table",
    )?;
    require(
        stream.first_lba == entry.first_lba,
        "first LBA differs from the partition table",
    )?;
    require(
        stream.len == entry.len,
        "stream length differs from the partition table",
    )
}

fn is_inside(offset: u64, len: u64, total: u64) -> bool {
    offset.checked_add(len).is_some_and(|end| end <= total)
}

pub(super) const fn require(condition: bool, detail: &'static str) -> Check {
    if condition { Ok(()) } else { Err(detail) }
}
