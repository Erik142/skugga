//! Section bodies as bytes. The fields are in file order.

use super::{
    BackupInfo, Disk, FailedWriters, OmittedRanges, RawExtent, Statistics, Stream, UnreadableRanges,
};

pub(super) fn info(info: &BackupInfo) -> Vec<u8> {
    let strings = [&info.tool_version, &info.host, &info.label];
    let mut out = info.created.to_le_bytes().to_vec();
    out.push(info.source.code());
    out.extend_from_slice(&[0; 7]);
    for string in strings {
        out.extend_from_slice(&string_len(string));
    }
    out.extend_from_slice(&[0; 2]);
    for string in strings {
        out.extend_from_slice(string.as_bytes());
    }
    out
}

pub(super) fn disk(disk: &Disk) -> Vec<u8> {
    let mut out = disk.logical_sector_size.to_le_bytes().to_vec();
    out.extend_from_slice(&disk.physical_sector_size.to_le_bytes());
    out.extend_from_slice(&disk.total_sectors.to_le_bytes());
    out.push(disk.partition_style.code());
    out.extend_from_slice(&[0; 7]);
    out.extend_from_slice(&disk.guid);
    out.extend_from_slice(&disk.partition_count.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out
}

pub(super) fn raw_extent(extent: &RawExtent) -> Vec<u8> {
    let mut out = extent.offset.to_le_bytes().to_vec();
    out.extend_from_slice(&count(extent.bytes.len()));
    out.extend_from_slice(&extent.role.code().to_le_bytes());
    out.extend_from_slice(&extent.bytes);
    out
}

pub(super) fn stream(stream: &Stream) -> Vec<u8> {
    let mut out = stream.index.to_le_bytes().to_vec();
    out.extend_from_slice(&stream.partition_number.to_le_bytes());
    out.extend_from_slice(&stream.type_guid);
    out.extend_from_slice(&stream.partition_guid);
    out.extend_from_slice(&stream.attributes.to_le_bytes());
    out.extend_from_slice(&stream.first_lba.to_le_bytes());
    out.extend_from_slice(&stream.len.to_le_bytes());
    out.extend_from_slice(&stream.allocation_unit.bytes().to_le_bytes());
    out.push(stream.content.code());
    out.push(stream.consistency.code());
    out.push(stream.encryption.code());
    out.push(stream.file_system.code());
    out.extend_from_slice(&stream.name);
    out.extend_from_slice(&stream.volume_serial.to_le_bytes());
    out.extend_from_slice(&count(stream.map_ids.len()));
    out.extend_from_slice(&[0; 4]);
    for id in &stream.map_ids {
        out.extend_from_slice(id.as_bytes());
    }
    out
}

pub(super) fn omitted(omitted: &OmittedRanges) -> Vec<u8> {
    let mut out = omitted.stream_index.to_le_bytes().to_vec();
    out.extend_from_slice(&count(omitted.ranges.len()));
    for range in &omitted.ranges {
        out.extend_from_slice(&range.offset.to_le_bytes());
        out.extend_from_slice(&range.len.to_le_bytes());
        out.extend_from_slice(&range.reason.code().to_le_bytes());
        out.extend_from_slice(&[0; 4]);
    }
    out
}

pub(super) fn unreadable(unreadable: &UnreadableRanges) -> Vec<u8> {
    let mut out = unreadable.stream_index.to_le_bytes().to_vec();
    out.extend_from_slice(&count(unreadable.ranges.len()));
    for range in &unreadable.ranges {
        out.extend_from_slice(&range.offset.to_le_bytes());
        out.extend_from_slice(&range.len.to_le_bytes());
    }
    out
}

pub(super) fn statistics(statistics: &Statistics) -> Vec<u8> {
    [
        statistics.used,
        statistics.new_raw,
        statistics.new_stored,
        statistics.duration_ms,
    ]
    .map(u64::to_le_bytes)
    .concat()
}

pub(super) fn failed_writers(writers: &FailedWriters) -> Vec<u8> {
    let mut out = count(writers.recorded.len()).to_vec();
    out.extend_from_slice(&writers.total.to_le_bytes());
    for writer in &writers.recorded {
        out.extend_from_slice(&writer.class_id);
        out.extend_from_slice(&writer.code.to_le_bytes());
        out.extend_from_slice(&string_len(&writer.name));
        out.extend_from_slice(&[0; 2]);
        out.extend_from_slice(writer.name.as_bytes());
    }
    out
}

fn string_len(string: &str) -> [u8; 2] {
    u16::try_from(string.len())
        .expect("strings have at most 1 KiB")
        .to_le_bytes()
}

/// A number of bytes or entries that `check` has limited to far below 2^32.
fn count(len: usize) -> [u8; 4] {
    u32::try_from(len)
        .expect("lists are limited before encoding")
        .to_le_bytes()
}
