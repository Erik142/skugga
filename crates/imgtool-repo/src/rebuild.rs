//! Rebuilding the index from pack files.
//!
//! Only new index files are written. Every readable pack is listed again, and damaged index
//! files are superseded. Healthy ones stay in force: one may list a pack that cannot be read
//! completely now, whose intact blobs would otherwise be lost.

use imgtool_format::header::{HEADER_LEN, ObjectId};
use imgtool_format::index::{EMPTY_INDEX_LEN, Index, IndexedPack, MAX_INDEX_LEN};
use imgtool_format::pack::{FOOTER_LEN, PackOutline};

use crate::cancel::CancelToken;
use crate::error::{Error, StorageOp};
use crate::reader::{read_at, read_index};
use crate::repository::{Repository, files, random_id};
use crate::storage::{ObjectKind, ObjectName};

/// What a rebuild did.
#[derive(Debug, Default)]
pub struct RebuildReport {
    /// Packs listed in the new index files.
    pub indexed_packs: u64,
    pub unreadable_packs: Vec<UnreadablePack>,
    /// Damaged index files that readers ignore from now on.
    pub superseded_indexes: Vec<ObjectName>,
}

/// A pack that a rebuild had to leave out.
#[derive(Debug)]
pub struct UnreadablePack {
    pub file: ObjectName,
    pub error: Error,
}

impl Repository {
    /// Writes new index files from the directories of the pack files, without modifying any
    /// published file. Records are not read, so a damaged blob is only noticed when it is used.
    ///
    /// Holds the writer lock, so it fails like [`start_session`](Self::start_session) does. A
    /// pack that cannot be read is reported and left out. If cancelled, no damaged index has
    /// been superseded.
    pub fn rebuild_index(&self, cancel: &CancelToken) -> Result<RebuildReport, Error> {
        rebuild(self, cancel, MAX_INDEX_LEN)
    }
}

fn rebuild(
    repository: &Repository,
    cancel: &CancelToken,
    max_index_len: usize,
) -> Result<RebuildReport, Error> {
    let _lock = repository.lock_for_writing()?;
    let damaged = damaged_indexes(repository, cancel)?;
    let mut report = RebuildReport {
        superseded_indexes: damaged.iter().copied().map(ObjectName::Index).collect(),
        ..RebuildReport::default()
    };
    let mut writer = IndexWriter::new(repository, damaged, max_index_len);
    for (id, _) in files::list_files(repository.storage(), ObjectKind::Pack)? {
        cancel.check()?;
        match read_pack(repository, id) {
            Ok(pack) => {
                writer.add(pack)?;
                report.indexed_packs += 1;
            }
            Err(error) => {
                // Every pack seems unreadable once the repository has disappeared.
                repository
                    .storage()
                    .len(&ObjectName::Config)
                    .map_err(|source| Error::storage(StorageOp::Len, source))?;
                let file = ObjectName::Pack(id);
                report.unreadable_packs.push(UnreadablePack { file, error });
            }
        }
    }
    cancel.check()?;
    writer.finish()?;
    Ok(report)
}

fn damaged_indexes(repository: &Repository, cancel: &CancelToken) -> Result<Vec<ObjectId>, Error> {
    let mut damaged = Vec::new();
    for (id, _) in files::list_files(repository.storage(), ObjectKind::Index)? {
        cancel.check()?;
        if read_index(repository, id)?.is_none() {
            damaged.push(id);
        }
    }
    Ok(damaged)
}

/// Reads and verifies the header, directory and footer of a pack.
fn read_pack(repository: &Repository, id: ObjectId) -> Result<IndexedPack, Error> {
    let name = ObjectName::Pack(id);
    let invalid = |error| Error::format(name, error);
    let chunk_size = repository.config().chunk_size();
    let mut file = files::open_file(repository.storage(), &name)?;
    let len = file
        .size()
        .map_err(|source| Error::storage(StorageOp::Len, source))?;
    let footer_offset = len.checked_sub(FOOTER_LEN as u64).ok_or(Error::Corrupt {
        object: name,
        detail: "pack is too short",
    })?;

    let mut header = [0; HEADER_LEN];
    read_at(file.as_mut(), name, 0, &mut header)?;
    let mut footer = [0; FOOTER_LEN];
    read_at(file.as_mut(), name, footer_offset, &mut footer)?;
    let outline = PackOutline::parse(&header, &footer, len).map_err(invalid)?;
    outline
        .header()
        .expect_ids(repository.id(), id)
        .map_err(invalid)?;

    let range = outline.directory_range();
    // The outline limits the directory to the entries of 2^20 blobs.
    let mut directory = vec![0; (range.end - range.start) as usize];
    read_at(file.as_mut(), name, range.start, &mut directory)?;
    let entries = outline.entries(&directory, chunk_size).map_err(invalid)?;
    IndexedPack::new(id, entries, chunk_size).map_err(invalid)
}

/// Publishes index files for packs, as many as the size limit requires.
struct IndexWriter<'r> {
    repository: &'r Repository,
    /// Named by the last file only, so that nothing is superseded before all packs are listed.
    superseded: Vec<ObjectId>,
    packs: Vec<IndexedPack>,
    /// The length of an index file with `packs` and `superseded`.
    len: usize,
    empty_len: usize,
    max_len: usize,
}

impl<'r> IndexWriter<'r> {
    fn new(repository: &'r Repository, superseded: Vec<ObjectId>, max_len: usize) -> Self {
        let empty_len = EMPTY_INDEX_LEN + size_of_val(superseded.as_slice());
        Self {
            repository,
            superseded,
            packs: Vec::new(),
            len: empty_len,
            empty_len,
            max_len,
        }
    }

    fn add(&mut self, pack: IndexedPack) -> Result<(), Error> {
        if !self.packs.is_empty() && self.len + pack.encoded_len() > self.max_len {
            let packs = std::mem::take(&mut self.packs);
            self.publish(vec![], packs)?;
            self.len = self.empty_len;
        }
        self.len += pack.encoded_len();
        self.packs.push(pack);
        Ok(())
    }

    fn finish(mut self) -> Result<(), Error> {
        let superseded = std::mem::take(&mut self.superseded);
        let packs = std::mem::take(&mut self.packs);
        if superseded.is_empty() && packs.is_empty() {
            return Ok(());
        }
        self.publish(superseded, packs)
    }

    fn publish(&self, superseded: Vec<ObjectId>, packs: Vec<IndexedPack>) -> Result<(), Error> {
        let id = random_id()?;
        let name = ObjectName::Index(id);
        let index = Index::new(self.repository.id(), id, superseded, packs)
            .map_err(|error| Error::format(name, error))?;
        files::publish_file(self.repository.storage(), &id, &name, &index.encode())
    }
}

#[cfg(test)]
mod tests;
