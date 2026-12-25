//! Listing packs again in new index files.

use imgtool_format::header::ObjectId;
use imgtool_format::index::{EMPTY_INDEX_LEN, Index, IndexedPack, MAX_INDEX_LEN};

use crate::error::Error;
use crate::pack_writer::MAX_UNINDEXED_BLOBS;
use crate::repository::{Repository, files, random_id};
use crate::storage::ObjectName;

/// Publishes index files for packs, as many as the limits require. Each is durable before the
/// next one is written.
pub(crate) struct IndexWriter<'r> {
    repository: &'r Repository,
    /// Named by the last file only, so that nothing is superseded before all packs are listed.
    superseded: Vec<ObjectId>,
    packs: Vec<IndexedPack>,
    /// The number of blobs in `packs`.
    blobs: usize,
    /// The length of an index file with `packs` and `superseded`.
    len: usize,
    empty_len: usize,
    pub(super) max_len: usize,
    /// Unless a single pack has more.
    pub(super) max_blobs: usize,
}

impl<'r> IndexWriter<'r> {
    pub(crate) fn new(repository: &'r Repository, superseded: Vec<ObjectId>) -> Self {
        let empty_len = EMPTY_INDEX_LEN + size_of_val(superseded.as_slice());
        Self {
            repository,
            superseded,
            packs: Vec::new(),
            blobs: 0,
            len: empty_len,
            empty_len,
            max_len: MAX_INDEX_LEN,
            max_blobs: MAX_UNINDEXED_BLOBS,
        }
    }

    pub(crate) fn add(&mut self, pack: IndexedPack) -> Result<(), Error> {
        let is_full = self.len + pack.encoded_len() > self.max_len
            || self.blobs + pack.entries().len() > self.max_blobs;
        if is_full && !self.packs.is_empty() {
            let packs = std::mem::take(&mut self.packs);
            self.publish(vec![], packs)?;
            self.len = self.empty_len;
            self.blobs = 0;
        }
        self.len += pack.encoded_len();
        self.blobs += pack.entries().len();
        self.packs.push(pack);
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<(), Error> {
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
        let storage = self.repository.storage();
        files::publish_file(storage, &id, &name, &index.encode())?;
        files::sync_published(storage, &name)?;
        files::sync_names(storage, &[name])
    }
}
