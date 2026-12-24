//! File records of `$MFT` and their attributes.

use crate::ntfs::boot::{Geometry, field};
use crate::ntfs::runlist::RunList;

const FIXUP_OFFSET: usize = 4;
const FIXUP_COUNT: usize = 6;
const FIRST_ATTRIBUTE: usize = 20;
const BYTES_IN_USE: usize = 24;

/// Fixups protect units of this size, whatever the sector size.
const FIXUP_UNIT: usize = 512;

const TYPE_DATA: u32 = 0x80;
const TYPE_END: u32 = 0xFFFF_FFFF;
/// Fields of an attribute.
const LEN: usize = 4;
const NON_RESIDENT: usize = 8;
const NAME_LEN: usize = 9;
const LOWEST_CLUSTER: usize = 16;
const RUNS_OFFSET: usize = 32;
const MIN_ATTRIBUTE_LEN: usize = 24;

/// A file record with its fixups undone.
pub(crate) struct FileRecord {
    bytes: Vec<u8>,
}

impl FileRecord {
    pub fn parse(mut bytes: Vec<u8>) -> Result<Self, &'static str> {
        if !bytes.starts_with(b"FILE") {
            return Err("a file record has no signature");
        }
        undo_fixups(&mut bytes).ok_or("a file record was not written completely")?;
        Ok(Self { bytes })
    }

    /// Where the content of the file is.
    pub fn data_runs(&self, geometry: Geometry) -> Result<RunList, &'static str> {
        const DAMAGED: &str = "a data attribute is damaged";
        let data = self.unnamed_data()?;
        let [non_resident] = field(data, NON_RESIDENT).ok_or(DAMAGED)?;
        if non_resident == 0 {
            return Err("a system file is stored inside its file record");
        }
        if u64::from_le_bytes(field(data, LOWEST_CLUSTER).ok_or(DAMAGED)?) != 0 {
            return Err("a data attribute does not start at the first cluster of its file");
        }
        let offset = u16::from_le_bytes(field(data, RUNS_OFFSET).ok_or(DAMAGED)?);
        let runs = data.get(offset.into()..).ok_or(DAMAGED)?;
        RunList::parse(runs, geometry)
            .ok_or("a run list is damaged, sparse or leads outside the volume")
    }

    fn unnamed_data(&self) -> Result<&[u8], &'static str> {
        self.attributes()
            .and_then(find_unnamed_data)
            .ok_or("the attributes of a file record are damaged")?
            .ok_or("a file record has no unnamed data attribute")
    }

    fn attributes(&self) -> Option<&[u8]> {
        let start = u16::from_le_bytes(field(&self.bytes, FIRST_ATTRIBUTE)?);
        let end = u32::from_le_bytes(field(&self.bytes, BYTES_IN_USE)?);
        self.bytes.get(start.into()..usize::try_from(end).ok()?)
    }
}

/// Returns `None` if the attributes are damaged, and `Some(None)` if none of them matches.
fn find_unnamed_data(mut rest: &[u8]) -> Option<Option<&[u8]>> {
    loop {
        let kind = u32::from_le_bytes(field(rest, 0)?);
        if kind == TYPE_END {
            return Some(None);
        }
        let (attribute, next) = split_attribute(rest)?;
        if kind == TYPE_DATA && attribute[NAME_LEN] == 0 {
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
fn undo_fixups(bytes: &mut [u8]) -> Option<()> {
    let offset = usize::from(u16::from_le_bytes(field(bytes, FIXUP_OFFSET)?));
    let count = usize::from(u16::from_le_bytes(field(bytes, FIXUP_COUNT)?));
    let (units, []) = bytes.as_chunks::<FIXUP_UNIT>() else {
        return None;
    };
    // The check value comes first, then the original bytes of each unit.
    if count != units.len() + 1 {
        return None;
    }
    let table = bytes.get(offset..offset + 2 * count)?.to_vec();
    let (check, originals) = table.split_at_checked(2)?;
    for (unit, original) in bytes
        .chunks_exact_mut(FIXUP_UNIT)
        .zip(originals.chunks_exact(2))
    {
        let end = &mut unit[FIXUP_UNIT - 2..];
        if end != check {
            return None;
        }
        end.copy_from_slice(original);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1024 bytes with the check value 0x0201 and the original bytes 3, 4 and 5, 6.
    fn protected() -> Vec<u8> {
        let mut bytes = vec![0; 1024];
        bytes[..4].copy_from_slice(b"FILE");
        bytes[4] = 48;
        bytes[6] = 3;
        bytes[48..54].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        bytes[510..512].copy_from_slice(&[1, 2]);
        bytes[1022..].copy_from_slice(&[1, 2]);
        bytes
    }

    #[test]
    fn fixups_are_undone() {
        let record = FileRecord::parse(protected()).unwrap();
        assert_eq!(record.bytes[508..514], [0, 0, 3, 4, 0, 0]);
        assert_eq!(record.bytes[1020..], [0, 0, 5, 6]);
    }

    #[test]
    fn broken_fixups_are_refused() {
        // Offset and new value of one byte.
        for (at, value) in [
            (510, 0),
            (511, 0),
            (1022, 0),
            (1023, 0),
            (48, 0),
            // Other counts, and tables behind the end.
            (6, 0),
            (6, 2),
            (6, 4),
            (7, 1),
            (5, 4),
            (5, 0xFF),
        ] {
            let mut bytes = protected();
            bytes[at] = value;
            assert!(FileRecord::parse(bytes).is_err(), "byte {at} = {value}");
        }
        assert!(FileRecord::parse(protected()[..1023].to_vec()).is_err());
        assert!(FileRecord::parse(b"FILE".to_vec()).is_err());
    }

    /// A record with these attributes.
    fn record(attributes: &[u8]) -> FileRecord {
        let mut bytes = protected();
        bytes[20] = 56;
        bytes[24..28].copy_from_slice(&(56 + attributes.len() as u32).to_le_bytes());
        bytes[56..56 + attributes.len()].copy_from_slice(attributes);
        FileRecord::parse(bytes).unwrap()
    }

    fn attribute(kind: u32, name_len: u8, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        bytes[..4].copy_from_slice(&kind.to_le_bytes());
        bytes[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        bytes[NAME_LEN] = name_len;
        bytes
    }

    #[test]
    fn the_unnamed_data_attribute_is_found_behind_others() {
        let mut attributes = attribute(0x10, 0, 72);
        attributes.extend(attribute(TYPE_DATA, 4, 32));
        attributes.extend(attribute(TYPE_DATA, 0, 40));
        attributes.extend(attribute(TYPE_DATA, 0, 24));
        attributes.extend(TYPE_END.to_le_bytes());
        assert_eq!(record(&attributes).unnamed_data().unwrap().len(), 40);
    }

    #[test]
    fn damaged_attribute_lists_are_refused() {
        let end = TYPE_END.to_le_bytes();
        let mut too_long = attribute(TYPE_DATA, 0, 24);
        too_long[4] = 25;
        let mut too_short = attribute(TYPE_DATA, 0, 24);
        too_short[4] = 23;
        let named = [attribute(TYPE_DATA, 1, 24), end.to_vec()].concat();
        let rows: [(&str, &[u8]); 7] = [
            ("empty", &[]),
            ("only the end", &end),
            ("only a named one", &named),
            ("without an end", &attribute(0x10, 0, 24)),
            ("cut off type", &end[..3]),
            ("longer than the record", &too_long),
            ("shorter than its header", &too_short),
        ];
        for (what, attributes) in rows {
            assert!(record(attributes).unnamed_data().is_err(), "{what}");
        }

        for (at, value) in [(20, 0xFF), (21, 0xFF), (25, 5), (27, 0xFF)] {
            let mut damaged = record(&end);
            damaged.bytes[at] = value;
            assert!(damaged.unnamed_data().is_err(), "byte {at} = {value}");
        }
    }
}
