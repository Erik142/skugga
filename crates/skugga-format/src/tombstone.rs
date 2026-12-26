//! Tombstone files (format.md section 9), which list packs that are about to be deleted.

use crate::FormatError;
use crate::bytes::Reader;
use crate::header::{self, FileHeader, FileKind, HEADER_LEN, ObjectId, TRAILER_LEN};

/// Largest accepted tombstone file.
pub const MAX_TOMBSTONE_LEN: usize = 16 << 20;

pub(crate) const OBJECT_ID_LEN: usize = 16;
const PREFIX_LEN: usize = 8;
const REPEATED: &str = "tombstone lists a pack twice";

/// A list of dead packs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tombstone {
    header: FileHeader,
    packs: Vec<ObjectId>,
}

impl Tombstone {
    /// Refuses a list that does not fit into one file or names a pack twice.
    pub fn new(
        repository_id: ObjectId,
        tombstone_id: ObjectId,
        packs: Vec<ObjectId>,
    ) -> Result<Self, FormatError> {
        let header = FileHeader::new(repository_id, tombstone_id);
        let tombstone = Self { header, packs };
        if tombstone.encoded_len() > MAX_TOMBSTONE_LEN {
            return Err(FormatError::InvalidArgument {
                detail: "too many packs for one tombstone file",
            });
        }
        if has_repeats(tombstone.packs.iter()) {
            return Err(FormatError::InvalidArgument { detail: REPEATED });
        }
        Ok(tombstone)
    }

    /// Higher than this version writes if the file comes from a newer program.
    pub const fn minor_version(&self) -> u16 {
        self.header.minor_version
    }

    pub fn packs(&self) -> &[ObjectId] {
        &self.packs
    }

    fn encoded_len(&self) -> usize {
        HEADER_LEN + PREFIX_LEN + self.packs.len() * OBJECT_ID_LEN + TRAILER_LEN
    }

    /// The complete file.
    pub fn encode(&self) -> Vec<u8> {
        let mut file = Vec::with_capacity(self.encoded_len());
        file.extend_from_slice(&self.header.encode(FileKind::Tombstone));
        // The file size limit keeps the count far below 2^32.
        file.extend_from_slice(&(self.packs.len() as u32).to_le_bytes());
        file.extend_from_slice(&[0; 4]);
        write_ids(&mut file, &self.packs);
        header::seal(&mut file);
        file
    }

    /// Parses a complete file, which must be this tombstone of this repository.
    pub fn parse(
        file: &[u8],
        repository_id: ObjectId,
        tombstone_id: ObjectId,
    ) -> Result<Self, FormatError> {
        let (header, payload) = header::parse_sealed(file, FileKind::Tombstone, MAX_TOMBSTONE_LEN)?;
        header.expect_ids(repository_id, tombstone_id)?;
        let packs = header.judge(Self::parse_payload(payload))?;
        Ok(Self { header, packs })
    }

    fn parse_payload(payload: &[u8]) -> Result<Vec<ObjectId>, FormatError> {
        let mut reader = Reader::new(payload);
        let count = reader.u32()?;
        reader.zeros(4)?;
        let packs = read_ids(&mut reader, count)?;
        if !reader.is_empty() {
            return Err(FormatError::corrupt("tombstone file is too long"));
        }
        if has_repeats(packs.iter()) {
            return Err(FormatError::corrupt(REPEATED));
        }
        Ok(packs)
    }
}

/// Needs 8 bytes of memory for each id.
pub(crate) fn has_repeats<'a>(ids: impl Iterator<Item = &'a ObjectId>) -> bool {
    let mut ids: Vec<_> = ids.collect();
    ids.sort_unstable();
    ids.windows(2).any(|pair| pair[0] == pair[1])
}

pub(crate) fn write_ids(out: &mut Vec<u8>, ids: &[ObjectId]) {
    for id in ids {
        out.extend_from_slice(id.as_bytes());
    }
}

/// Reads `count` ids. Allocates only if that many are there.
pub(crate) fn read_ids(reader: &mut Reader<'_>, count: u32) -> Result<Vec<ObjectId>, FormatError> {
    let len = (count as usize)
        .checked_mul(OBJECT_ID_LEN)
        .ok_or(FormatError::corrupt("too many ids"))?;
    let (ids, _) = reader.take(len)?.as_chunks();
    Ok(ids.iter().copied().map(ObjectId::from_bytes).collect())
}
