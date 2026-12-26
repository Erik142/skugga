//! The first sector of a disk.

const SIGNATURE: Option<&[u8]> = Some(&[0x55, 0xAA]);
const ENTRIES: usize = 446;
const ENTRY_LEN: usize = 16;
const STATUS: usize = 0;
const TYPE: usize = 4;
const PROTECTIVE_TYPE: u8 = 0xEE;

/// What the first sector of a disk says about its partitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mbr {
    /// Has an entry of type 0xEE, so the disk should have a GPT.
    Protective,
    /// Lists partitions of other types only.
    Partitioned,
    /// Is not an MBR. It may be the boot sector of a volume.
    Absent,
}

impl Mbr {
    /// Examines the first 512 bytes.
    pub fn read(sector: &[u8]) -> Self {
        if sector.get(510..512) != SIGNATURE {
            return Self::Absent;
        }
        let entries = || sector[ENTRIES..510].as_chunks::<ENTRY_LEN>().0.iter();
        if entries().any(|entry| entry[TYPE] == PROTECTIVE_TYPE) {
            return Self::Protective;
        }
        // In the boot sector of a volume, other data fills this place.
        let is_table = entries().all(|entry| matches!(entry[STATUS], 0 | 0x80));
        if is_table && entries().any(|entry| entry[TYPE] != 0) {
            Self::Partitioned
        } else {
            Self::Absent
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Mbr;

    #[test]
    fn first_sector_is_classified() {
        // Status and type of the last entry, last byte of the signature.
        let rows = [
            (0, 0xEE, 0xAA, Mbr::Protective),
            (0x12, 0xEE, 0xAA, Mbr::Protective),
            (0, 0xEE, 0, Mbr::Absent),
            (0, 0x07, 0xAA, Mbr::Partitioned),
            (0x80, 0x07, 0xAA, Mbr::Partitioned),
            (0x12, 0x07, 0xAA, Mbr::Absent),
            (0, 0, 0xAA, Mbr::Absent),
        ];
        for (status, kind, signature, expected) in rows {
            let mut sector = [0; 512];
            sector[494] = status;
            sector[498] = kind;
            sector[510] = 0x55;
            sector[511] = signature;
            assert_eq!(Mbr::read(&sector), expected, "{status:#x} {kind:#x}");
            assert_eq!(Mbr::read(&sector[..511]), Mbr::Absent);
        }
    }
}
