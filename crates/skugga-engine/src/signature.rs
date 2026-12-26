//! Marks of file systems and volume sets at the start of a partition.

use std::ops::Range;

use crate::Error;
use crate::source::{BlockSource, read_range};

/// Covers every mark below.
const HEAD_LEN: u64 = 8192;
/// Where each mark is, and its bytes.
type Mark = (usize, &'static [u8]);

/// Linux md (metadata 1.2) and LVM keep their label after the first sector, so an older file
/// system in the same place can still look intact.
const VOLUME_SETS: [Mark; 5] = [
    (4096, b"\xFC\x4E\x2B\xA9"),
    (0, b"LABELONE"),
    (512, b"LABELONE"),
    (1024, b"LABELONE"),
    (1536, b"LABELONE"),
];

/// NTFS, `BitLocker`, exFAT, FAT, ext, XFS and LUKS.
const FILE_SYSTEMS: [Mark; 9] = [
    (3, b"NTFS    "),
    (3, b"-FVE-FS-"),
    (3, b"EXFAT   "),
    (54, b"FAT12   "),
    (54, b"FAT16   "),
    (82, b"FAT32   "),
    (1080, b"\x53\xEF"),
    (0, b"XFSB"),
    (0, b"LUKS\xBA\xBE"),
];

/// Whether the partition is part of a software RAID or an LVM volume group.
pub(crate) fn is_volume_set_member(
    source: &dyn BlockSource,
    partition: &Range<u64>,
) -> Result<bool, Error> {
    has_any(source, partition, &VOLUME_SETS)
}

/// Whether the partition starts like a file system or a volume set.
pub(crate) fn has_content(source: &dyn BlockSource, partition: &Range<u64>) -> Result<bool, Error> {
    Ok(has_any(source, partition, &FILE_SYSTEMS)? || is_volume_set_member(source, partition)?)
}

fn has_any(
    source: &dyn BlockSource,
    partition: &Range<u64>,
    marks: &[Mark],
) -> Result<bool, Error> {
    let len = partition.end.saturating_sub(partition.start).min(HEAD_LEN);
    let head = read_range(source, partition.start..partition.start + len)?;
    Ok(marks
        .iter()
        .any(|&(at, mark)| head.get(at..at + mark.len()) == Some(mark)))
}
