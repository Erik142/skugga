//! File records of `$MFT` and their attributes.

use crate::ntfs::boot::{Geometry, field};
use crate::ntfs::runlist::RunList;

const FIXUP_OFFSET: usize = 4;
const FIXUP_COUNT: usize = 6;
const FIRST_ATTRIBUTE: usize = 20;
const RECORD_FLAGS: usize = 22;
const BYTES_IN_USE: usize = 24;

const IN_USE: u16 = 1;

/// Fixups protect units of this size, whatever the sector size (`NTFS_BLOCK_SIZE` in ntfs-3g).
pub(super) const FIXUP_UNIT: usize = 512;
/// Length of the header before the earliest place of the fixup table.
const FIXUP_HEADER_LEN: usize = 8;

const TYPE_ATTRIBUTE_LIST: u32 = 0x20;
const TYPE_VOLUME_INFORMATION: u32 = 0x70;
const TYPE_DATA: u32 = 0x80;
const TYPE_END: u32 = 0xFFFF_FFFF;
/// Fields of an attribute.
const LEN: usize = 4;
const NON_RESIDENT: usize = 8;
const NAME_LEN: usize = 9;
/// Compressed (any of the lower 8 bits), encrypted (0x4000) and sparse (0x8000).
const ATTRIBUTE_FLAGS: usize = 12;
/// Of a resident attribute.
const CONTENT_LEN: usize = 16;
const CONTENT_OFFSET: usize = 20;
/// Of a non-resident attribute.
const LOWEST_CLUSTER: usize = 16;
const HIGHEST_CLUSTER: usize = 24;
const RUNS_OFFSET: usize = 32;
const ALLOCATED_LEN: usize = 40;
const DATA_LEN: usize = 48;
const VALID_LEN: usize = 56;
const MIN_ATTRIBUTE_LEN: usize = 24;
/// In the volume information.
const VOLUME_FLAGS: usize = 10;

const DAMAGED: &str = "a data attribute is damaged";

/// The content of a system file.
pub(crate) struct Content {
    pub runs: RunList,
    /// In bytes.
    pub len: u64,
    /// In bytes. What follows in the file was never written and reads as zeros.
    valid_len: u64,
}

impl Content {
    /// Whether the first `len` bytes were written and are in the runs.
    pub fn holds(&self, len: u64) -> bool {
        len <= self.valid_len && self.runs.covers(len)
    }
}

/// A file record in use, with its fixups undone.
pub(crate) struct FileRecord {
    bytes: Vec<u8>,
}

impl FileRecord {
    pub fn parse(mut bytes: Vec<u8>) -> Result<Self, &'static str> {
        if !bytes.starts_with(b"FILE") {
            return Err("a file record has no signature");
        }
        undo_fixups(&mut bytes).ok_or("a file record was not written completely")?;
        let flags = field(&bytes, RECORD_FLAGS).map_or(0, u16::from_le_bytes);
        if flags & IN_USE == 0 {
            return Err("the file record of a system file is not in use");
        }
        Ok(Self { bytes })
    }

    /// The content of a file that this record describes alone and completely.
    pub fn whole_data(&self, geometry: Geometry) -> Result<Content, &'static str> {
        self.refuse_attribute_list()?;
        let content = self.data(geometry)?;
        let clusters = content.runs.clusters();
        if clusters > geometry.cluster_count {
            return Err("a system file is larger than the volume");
        }
        // As in ntfs-3g, 0 says nothing.
        let highest =
            u64::from_le_bytes(field(self.unnamed_data()?, HIGHEST_CLUSTER).ok_or(DAMAGED)?);
        if highest != 0 && highest.checked_add(1) != Some(clusters) {
            return Err("a run list does not end where its attribute does");
        }
        Ok(content)
    }

    /// The flags of the volume, which are in the record of `$Volume`.
    pub fn volume_flags(&self) -> Result<u16, &'static str> {
        self.refuse_attribute_list()?;
        self.find(TYPE_VOLUME_INFORMATION)?
            .and_then(resident_content)
            .and_then(|content| field(content, VOLUME_FLAGS))
            .map(u16::from_le_bytes)
            .ok_or("the flags of the volume are missing or damaged")
    }

    /// With such a list, attributes can also be in other records.
    fn refuse_attribute_list(&self) -> Result<(), &'static str> {
        match self.find(TYPE_ATTRIBUTE_LIST)? {
            Some(_) => Err("a system file has an attribute list"),
            None => Ok(()),
        }
    }

    /// The content of the file as far as this record describes it.
    pub fn data(&self, geometry: Geometry) -> Result<Content, &'static str> {
        let data = self.unnamed_data()?;
        let [non_resident] = field(data, NON_RESIDENT).ok_or(DAMAGED)?;
        if non_resident == 0 {
            return Err("a system file is stored inside its file record");
        }
        if field(data, ATTRIBUTE_FLAGS).ok_or(DAMAGED)? != [0; 2] {
            return Err("a system file is compressed, sparse or encrypted");
        }
        if u64::from_le_bytes(field(data, LOWEST_CLUSTER).ok_or(DAMAGED)?) != 0 {
            return Err("a data attribute does not start at the first cluster of its file");
        }
        let (len, valid_len) =
            lengths(data).ok_or("the sizes of a system file contradict each other")?;
        let offset = u16::from_le_bytes(field(data, RUNS_OFFSET).ok_or(DAMAGED)?);
        let runs = data.get(offset.into()..).ok_or(DAMAGED)?;
        let runs = RunList::parse(runs, geometry)
            .ok_or("a run list is damaged, sparse or leads outside the volume")?;
        Ok(Content {
            runs,
            len,
            valid_len,
        })
    }

    fn unnamed_data(&self) -> Result<&[u8], &'static str> {
        self.find(TYPE_DATA)?
            .ok_or("a file record has no unnamed data attribute")
    }

    /// Returns the first unnamed attribute of this type.
    fn find(&self, kind: u32) -> Result<Option<&[u8]>, &'static str> {
        self.attributes()
            .and_then(|attributes| find_unnamed(attributes, kind))
            .ok_or("the attributes of a file record are damaged")
    }

    fn attributes(&self) -> Option<&[u8]> {
        let start = u16::from_le_bytes(field(&self.bytes, FIRST_ATTRIBUTE)?);
        let end = u32::from_le_bytes(field(&self.bytes, BYTES_IN_USE)?);
        self.bytes.get(start.into()..usize::try_from(end).ok()?)
    }
}

fn resident_content(attribute: &[u8]) -> Option<&[u8]> {
    if attribute.get(NON_RESIDENT) != Some(&0) {
        return None;
    }
    let len = u32::from_le_bytes(field(attribute, CONTENT_LEN)?);
    let offset = u16::from_le_bytes(field(attribute, CONTENT_OFFSET)?);
    attribute
        .get(offset.into()..)?
        .get(..usize::try_from(len).ok()?)
}

/// Returns the length of a non-resident attribute, and how much of it is valid. Returns `None` if
/// they are negative or more than what is allocated.
fn lengths(attribute: &[u8]) -> Option<(u64, u64)> {
    let size = |offset| u64::try_from(i64::from_le_bytes(field(attribute, offset)?)).ok();
    let valid = size(VALID_LEN)?;
    let len = size(DATA_LEN)?;
    (valid <= len && len <= size(ALLOCATED_LEN)?).then_some((len, valid))
}

/// Returns `None` if the attributes are damaged, and `Some(None)` if none of them matches.
fn find_unnamed(mut rest: &[u8], kind: u32) -> Option<Option<&[u8]>> {
    loop {
        let found = u32::from_le_bytes(field(rest, 0)?);
        if found == TYPE_END {
            return Some(None);
        }
        let (attribute, next) = split_attribute(rest)?;
        if found == kind && attribute[NAME_LEN] == 0 {
            return Some(Some(attribute));
        }
        rest = next;
    }
}

/// Splits after the first attribute, which has at least `MIN_ATTRIBUTE_LEN` bytes.
fn split_attribute(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let len = usize::try_from(u32::from_le_bytes(field(bytes, LEN)?)).ok()?;
    if len < MIN_ATTRIBUTE_LEN {
        return None;
    }
    bytes.split_at_checked(len)
}

/// Puts back the last two bytes of each unit. On disk they hold a check value, which shows
/// whether all units were written. Returns `None` if one was not.
pub(super) fn undo_fixups(bytes: &mut [u8]) -> Option<()> {
    let offset = usize::from(u16::from_le_bytes(field(bytes, FIXUP_OFFSET)?));
    let count = usize::from(u16::from_le_bytes(field(bytes, FIXUP_COUNT)?));
    let (units, []) = bytes.as_chunks::<FIXUP_UNIT>() else {
        return None;
    };
    // The check value comes first, then the original bytes of each unit. The end of a unit cannot
    // be part of the table, because it is replaced itself.
    let place = FIXUP_HEADER_LEN..=FIXUP_UNIT - 2;
    if count != units.len() + 1
        || !offset.is_multiple_of(2)
        || !place.contains(&offset)
        || !place.contains(&(offset + 2 * count))
    {
        return None;
    }
    let table = bytes.get(offset..offset + 2 * count)?.to_vec();
    let (check, originals) = table.split_at_checked(2)?;
    let units = bytes.as_chunks_mut::<FIXUP_UNIT>().0;
    for (unit, original) in units.iter_mut().zip(originals.as_chunks::<2>().0) {
        let end = &mut unit[FIXUP_UNIT - 2..];
        if end != check {
            return None;
        }
        end.copy_from_slice(original);
    }
    Some(())
}

#[cfg(test)]
mod tests;
