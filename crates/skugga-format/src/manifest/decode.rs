//! Section bodies to values. Rules that span several fields are in `check`.

use super::{
    BackupInfo, Consistency, DISK, Disk, Encryption, ExtentRole, FAILED_WRITERS, FailedWriter,
    FailedWriters, FileSystem, INFO, ManifestContent, OMITTED, OmitReason, OmittedRange,
    OmittedRanges, PartitionStyle, RAW_EXTENT, RawExtent, STATISTICS, STREAM, SourceKind,
    Statistics, Stream, StreamContent, UNREADABLE, UnreadableRange, UnreadableRanges, writers,
};
use crate::blob::BlobId;
use crate::bytes::Reader;
use crate::region_map::AllocationUnit;
use crate::section::{Section, SectionSpec};
use crate::{Feature, FormatError};

/// A partition table of another kind: MBR.
const RESERVED_STYLE: u8 = 2;
/// BitLocker ciphertext.
const RESERVED_CONTENT: u8 = 4;

/// Expects the sections in file order, and those that are not repeatable at most once.
pub(super) fn content(sections: &[Section<'_>]) -> Result<ManifestContent, FormatError> {
    let bodies = |spec: SectionSpec| {
        sections
            .iter()
            .filter(move |section| section.tag == spec.tag)
            .map(|section| Reader::new(section.body))
    };
    let missing = FormatError::corrupt("backup info or disk section is missing");
    Ok(ManifestContent {
        info: info(bodies(INFO).next().ok_or(missing)?)?,
        disk: disk(bodies(DISK).next().ok_or(missing)?)?,
        raw_extents: bodies(RAW_EXTENT)
            .map(raw_extent)
            .collect::<Result<_, _>>()?,
        streams: bodies(STREAM).map(stream).collect::<Result<_, _>>()?,
        omitted: bodies(OMITTED).map(omitted).collect::<Result<_, _>>()?,
        statistics: bodies(STATISTICS).next().map(statistics).transpose()?,
        failed_writers: bodies(FAILED_WRITERS)
            .next()
            .map(failed_writers)
            .transpose()?,
        unreadable: bodies(UNREADABLE)
            .map(unreadable)
            .collect::<Result<_, _>>()?,
    })
}

fn info(mut reader: Reader<'_>) -> Result<BackupInfo, FormatError> {
    let created = reader.u64()?;
    let source = SourceKind::from_code(reader.u8()?)?;
    reader.zeros(7)?;
    let [tool_version, host, label] = [reader.u16()?, reader.u16()?, reader.u16()?];
    reader.zeros(2)?;
    let info = BackupInfo {
        created,
        source,
        tool_version: string(&mut reader, tool_version)?,
        host: string(&mut reader, host)?,
        label: string(&mut reader, label)?,
    };
    end(&reader)?;
    Ok(info)
}

fn string(reader: &mut Reader<'_>, len: u16) -> Result<String, FormatError> {
    let bytes = reader.take(len.into())?;
    let text = str::from_utf8(bytes).map_err(|_| FormatError::corrupt("text is not UTF-8"))?;
    Ok(text.to_owned())
}

fn disk(mut reader: Reader<'_>) -> Result<Disk, FormatError> {
    let logical_sector_size = reader.u32()?;
    let physical_sector_size = reader.u32()?;
    let total_sectors = reader.u64()?;
    let style = refuse_reserved("partition style", reader.u8()?, RESERVED_STYLE)?;
    let partition_style = PartitionStyle::from_code(style)?;
    reader.zeros(7)?;
    let guid = reader.array()?;
    let partition_count = reader.u32()?;
    reader.zeros(4)?;
    end(&reader)?;
    Ok(Disk {
        logical_sector_size,
        physical_sector_size,
        total_sectors,
        partition_style,
        guid,
        partition_count,
    })
}

fn raw_extent(mut reader: Reader<'_>) -> Result<RawExtent, FormatError> {
    let offset = reader.u64()?;
    let len = reader.u32()?;
    let role = ExtentRole::from_code(reader.u32()?)?;
    let bytes = reader.take(to_usize(len)?)?;
    end(&reader)?;
    Ok(RawExtent {
        offset,
        role,
        bytes: bytes.to_vec(),
    })
}

fn stream(mut reader: Reader<'_>) -> Result<Stream, FormatError> {
    // Fields of a struct expression are evaluated in the order written, which is the file order.
    let stream = Stream {
        index: reader.u32()?,
        partition_number: reader.u32()?,
        type_guid: reader.array()?,
        partition_guid: reader.array()?,
        attributes: reader.u64()?,
        first_lba: reader.u64()?,
        len: reader.u64()?,
        allocation_unit: AllocationUnit::new(reader.u32()?)
            .map_err(|_| FormatError::corrupt("allocation unit is outside the limits"))?,
        content: StreamContent::from_code(refuse_reserved(
            "stream content",
            reader.u8()?,
            RESERVED_CONTENT,
        )?)?,
        consistency: Consistency::from_code(reader.u8()?)?,
        encryption: Encryption::from_code(reader.u8()?)?,
        file_system: FileSystem::from_code(reader.u8()?)?,
        name: reader.array()?,
        volume_serial: reader.u64()?,
        map_ids: map_ids(&mut reader)?,
    };
    end(&reader)?;
    Ok(stream)
}

fn map_ids(reader: &mut Reader<'_>) -> Result<Vec<BlobId>, FormatError> {
    let count = reader.u32()?;
    reader.zeros(4)?;
    let ids = entries::<32>(reader, count)?;
    Ok(ids.iter().copied().map(BlobId::from_bytes).collect())
}

fn omitted(mut reader: Reader<'_>) -> Result<OmittedRanges, FormatError> {
    let stream_index = reader.u32()?;
    let count = reader.u32()?;
    let ranges = entries::<24>(&mut reader, count)?
        .iter()
        .map(|entry| omitted_range(Reader::new(entry)))
        .collect::<Result<_, _>>()?;
    end(&reader)?;
    Ok(OmittedRanges {
        stream_index,
        ranges,
    })
}

fn omitted_range(mut reader: Reader<'_>) -> Result<OmittedRange, FormatError> {
    let range = OmittedRange {
        offset: reader.u64()?,
        len: reader.u64()?,
        reason: OmitReason::from_code(reader.u32()?)?,
    };
    reader.zeros(4)?;
    Ok(range)
}

fn unreadable(mut reader: Reader<'_>) -> Result<UnreadableRanges, FormatError> {
    let stream_index = reader.u32()?;
    let count = reader.u32()?;
    let ranges = entries::<16>(&mut reader, count)?
        .iter()
        .map(|entry| unreadable_range(Reader::new(entry)))
        .collect::<Result<_, _>>()?;
    end(&reader)?;
    Ok(UnreadableRanges {
        stream_index,
        ranges,
    })
}

fn unreadable_range(mut reader: Reader<'_>) -> Result<UnreadableRange, FormatError> {
    Ok(UnreadableRange {
        offset: reader.u64()?,
        len: reader.u64()?,
    })
}

fn statistics(mut reader: Reader<'_>) -> Result<Statistics, FormatError> {
    let statistics = Statistics {
        used: reader.u64()?,
        new_raw: reader.u64()?,
        new_stored: reader.u64()?,
        duration_ms: reader.u64()?,
    };
    end(&reader)?;
    Ok(statistics)
}

fn failed_writers(mut reader: Reader<'_>) -> Result<FailedWriters, FormatError> {
    let count = to_usize(reader.u32()?)?;
    let total = reader.u32()?;
    // Before the list is read, because an entry takes more room in memory than in the file.
    writers::check_count(count).map_err(FormatError::corrupt)?;
    let recorded = (0..count)
        .map(|_| failed_writer(&mut reader))
        .collect::<Result<_, _>>()?;
    end(&reader)?;
    Ok(FailedWriters { total, recorded })
}

fn failed_writer(reader: &mut Reader<'_>) -> Result<FailedWriter, FormatError> {
    let class_id = reader.array()?;
    let code = reader.u32()?;
    let name_len = reader.u16()?;
    reader.zeros(2)?;
    Ok(FailedWriter {
        class_id,
        name: string(reader, name_len)?,
        code,
    })
}

/// Takes `count` entries of `N` bytes, so the count is known to be real before it is used.
fn entries<'a, const N: usize>(
    reader: &mut Reader<'a>,
    count: u32,
) -> Result<&'a [[u8; N]], FormatError> {
    let len = to_usize(count)?
        .checked_mul(N)
        .ok_or(FormatError::corrupt("list is longer than its section"))?;
    // The length is a multiple of `N`, so nothing remains.
    let (entries, _) = reader.take(len)?.as_chunks();
    Ok(entries)
}

fn to_usize(value: u32) -> Result<usize, FormatError> {
    usize::try_from(value).map_err(|_| FormatError::corrupt("list is longer than its section"))
}

fn end(reader: &Reader<'_>) -> Result<(), FormatError> {
    if !reader.is_empty() {
        return Err(FormatError::corrupt("section is longer than its content"));
    }
    Ok(())
}

/// Tells a value that a later version may write from a damaged one.
fn refuse_reserved(field: &'static str, value: u8, reserved: u8) -> Result<u8, FormatError> {
    if value == reserved {
        let value = value.into();
        let what = Feature::ReservedValue { field, value };
        return Err(FormatError::Unsupported { what });
    }
    Ok(value)
}
