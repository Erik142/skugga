//! Index files (format.md section 7), which list the blobs of published packs.

use crate::FormatError;
use crate::bytes::Reader;
use crate::config::ChunkSize;
use crate::header::{self, FileHeader, FileKind, HEADER_LEN, ObjectId, TRAILER_LEN};
use crate::pack::{self, DIRECTORY_ENTRY_LEN, FOOTER_LEN, PackEntry};
use crate::tombstone::{OBJECT_ID_LEN, has_repeats, read_ids, write_ids};

/// Largest accepted index file. Writers split a larger index.
pub const MAX_INDEX_LEN: usize = 256 << 20;
/// Length of an index file without packs and superseded indexes. Each pack adds
/// [`IndexedPack::encoded_len`] and each superseded index 16 bytes.
pub const EMPTY_INDEX_LEN: usize = HEADER_LEN + PREFIX_LEN + TRAILER_LEN;

const PREFIX_LEN: usize = 8;
const PACK_HEADER_LEN: usize = 32;

/// A pack and the blobs in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedPack {
    id: ObjectId,
    file_len: u64,
    entries: Vec<PackEntry>,
}

impl IndexedPack {
    /// Takes the directory entries of a pack. Refuses entries that no valid pack can have.
    pub fn new(
        id: ObjectId,
        entries: Vec<PackEntry>,
        chunk_size: ChunkSize,
    ) -> Result<Self, FormatError> {
        let invalid = |_| FormatError::InvalidArgument {
            detail: "pack entries break the rules for packs",
        };
        let file_len = pack_len(&entries, chunk_size).map_err(invalid)?;
        Ok(Self {
            id,
            file_len,
            entries,
        })
    }

    pub const fn id(&self) -> ObjectId {
        self.id
    }

    /// The length that the pack file must have.
    pub const fn file_len(&self) -> u64 {
        self.file_len
    }

    pub fn entries(&self) -> &[PackEntry] {
        &self.entries
    }

    /// How much this pack adds to the length of an index file.
    pub fn encoded_len(&self) -> usize {
        PACK_HEADER_LEN + self.entries.len() * DIRECTORY_ENTRY_LEN
    }

    fn write_to(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.id.as_bytes());
        out.extend_from_slice(&self.file_len.to_le_bytes());
        // A pack has at most 2^20 blobs.
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        for entry in &self.entries {
            out.extend_from_slice(&entry.encode());
        }
    }

    fn parse(reader: &mut Reader<'_>, chunk_size: ChunkSize) -> Result<Self, FormatError> {
        let id = ObjectId::from_bytes(reader.array()?);
        let file_len = reader.u64()?;
        let blob_count = reader.u32()?;
        reader.zeros(4)?;
        // This also limits the blob count.
        let records_end = pack::records_end(file_len, blob_count)?;
        let directory = reader.take(blob_count as usize * DIRECTORY_ENTRY_LEN)?;
        Ok(Self {
            id,
            file_len,
            entries: pack::parse_entries(directory, records_end, chunk_size)?,
        })
    }
}

/// The length of the pack with these entries, which must describe contiguous valid records.
fn pack_len(entries: &[PackEntry], chunk_size: ChunkSize) -> Result<u64, FormatError> {
    let mut end = HEADER_LEN as u64;
    for entry in entries {
        entry.info.check(chunk_size)?;
        if u64::from(entry.offset) != end {
            return Err(FormatError::corrupt("blob records are not contiguous"));
        }
        end += entry.info.record_len();
    }
    let file_len = end + (entries.len() * DIRECTORY_ENTRY_LEN + FOOTER_LEN) as u64;
    let blob_count = u32::try_from(entries.len()).unwrap_or(u32::MAX);
    pack::records_end(file_len, blob_count)?;
    Ok(file_len)
}

/// An index file whose content keeps all rules of the format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    header: FileHeader,
    superseded: Vec<ObjectId>,
    packs: Vec<IndexedPack>,
}

impl Index {
    /// `superseded` names indexes that readers must ignore from now on. Refuses content that
    /// does not fit into one file, repeated ids, and an index that supersedes itself.
    pub fn new(
        repository_id: ObjectId,
        index_id: ObjectId,
        superseded: Vec<ObjectId>,
        packs: Vec<IndexedPack>,
    ) -> Result<Self, FormatError> {
        let index = Self {
            header: FileHeader::new(repository_id, index_id),
            superseded,
            packs,
        };
        if index.encoded_len() > MAX_INDEX_LEN {
            return Err(FormatError::InvalidArgument {
                detail: "index is larger than the limit",
            });
        }
        index
            .check_ids(index_id)
            .map_err(|detail| FormatError::InvalidArgument { detail })?;
        Ok(index)
    }

    /// Repeated ids would leave open which entry counts. The error says what is wrong.
    fn check_ids(&self, index_id: ObjectId) -> Result<(), &'static str> {
        if self.superseded.contains(&index_id) {
            return Err("index supersedes itself");
        }
        if has_repeats(self.superseded.iter()) {
            return Err("index names a superseded index twice");
        }
        if has_repeats(self.packs.iter().map(|pack| &pack.id)) {
            return Err("index lists a pack twice");
        }
        Ok(())
    }

    /// Higher than this version writes if the file comes from a newer program.
    pub const fn minor_version(&self) -> u16 {
        self.header.minor_version
    }

    pub fn superseded(&self) -> &[ObjectId] {
        &self.superseded
    }

    pub fn packs(&self) -> &[IndexedPack] {
        &self.packs
    }

    fn encoded_len(&self) -> usize {
        let packs: usize = self.packs.iter().map(IndexedPack::encoded_len).sum();
        EMPTY_INDEX_LEN + self.superseded.len() * OBJECT_ID_LEN + packs
    }

    /// The complete file.
    pub fn encode(&self) -> Vec<u8> {
        let mut file = Vec::with_capacity(self.encoded_len());
        file.extend_from_slice(&self.header.encode(FileKind::Index));
        // The file size limit keeps both counts far below 2^32.
        file.extend_from_slice(&(self.packs.len() as u32).to_le_bytes());
        file.extend_from_slice(&(self.superseded.len() as u32).to_le_bytes());
        write_ids(&mut file, &self.superseded);
        for pack in &self.packs {
            pack.write_to(&mut file);
        }
        header::seal(&mut file);
        file
    }

    /// Parses a complete file, which must be this index of this repository.
    pub fn parse(
        file: &[u8],
        repository_id: ObjectId,
        index_id: ObjectId,
        chunk_size: ChunkSize,
    ) -> Result<Self, FormatError> {
        let (header, payload) = header::parse_sealed(file, FileKind::Index, MAX_INDEX_LEN)?;
        header.expect_ids(repository_id, index_id)?;
        header.judge(Self::parse_payload(header, payload, chunk_size))
    }

    fn parse_payload(
        header: FileHeader,
        payload: &[u8],
        chunk_size: ChunkSize,
    ) -> Result<Self, FormatError> {
        let mut reader = Reader::new(payload);
        let pack_count = reader.u32()?;
        let superseded_count = reader.u32()?;
        let superseded = read_ids(&mut reader, superseded_count)?;

        let pack_count = pack_count as usize;
        if pack_count > payload.len() / PACK_HEADER_LEN {
            return Err(FormatError::corrupt("index has fewer packs than it says"));
        }
        let mut packs = Vec::with_capacity(pack_count);
        for _ in 0..pack_count {
            packs.push(IndexedPack::parse(&mut reader, chunk_size)?);
        }
        if !reader.is_empty() {
            return Err(FormatError::corrupt("index file is too long"));
        }
        let index = Self {
            header,
            superseded,
            packs,
        };
        index
            .check_ids(header.object_id)
            .map_err(FormatError::corrupt)?;
        Ok(index)
    }
}
