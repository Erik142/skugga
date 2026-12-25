//! Writing blobs to pack files, and index files for the packs.

use imgtool_format::blob::BlobRecord;
use imgtool_format::header::{FileHeader, ObjectId};
use imgtool_format::index::{EMPTY_INDEX_LEN, Index, IndexedPack, MAX_INDEX_LEN};
use imgtool_format::pack::{PackBuilder, PackEntry};

use crate::error::Error;
use crate::mem_index::{MemIndex, PackKey};
use crate::repository::{Repository, files, random_id};
use crate::storage::{ObjectName, TmpFile};

/// Blobs that no index file lists yet are kept in lists of 48 bytes each, up to three at a time
/// while a pack is finished. With this limit they take about 20 MiB, however small the blobs are.
pub(crate) const MAX_UNINDEXED_BLOBS: usize = 1 << 17;

/// Fills one pack after the other. After an error it must not be used any more.
pub(crate) struct PackWriter<'r> {
    repository: &'r Repository,
    index_interval: u64,
    max_index_len: usize,
    max_unindexed_blobs: usize,
    is_durable: bool,
    open: Option<OpenPack>,
    /// Published packs that no index file lists yet, their total size, the number of their blobs,
    /// and the length of an index file for them.
    unindexed: Vec<IndexedPack>,
    unindexed_len: u64,
    unindexed_blobs: usize,
    index_len: usize,
}

impl<'r> PackWriter<'r> {
    /// Publishes an index each time new packs reach `index_interval` bytes or
    /// [`MAX_UNINDEXED_BLOBS`].
    pub(crate) fn new(repository: &'r Repository, index_interval: u64) -> Self {
        Self {
            repository,
            index_interval,
            max_index_len: MAX_INDEX_LEN,
            max_unindexed_blobs: MAX_UNINDEXED_BLOBS,
            is_durable: false,
            open: None,
            unindexed: Vec::new(),
            unindexed_len: 0,
            unindexed_blobs: 0,
            index_len: EMPTY_INDEX_LEN,
        }
    }

    /// Makes packs durable before an index lists them, and then the index, so that other copies of
    /// the blobs can be deleted.
    pub(crate) fn durable(self) -> Self {
        Self {
            is_durable: true,
            ..self
        }
    }

    /// Writes a blob and adds it to `index`.
    pub(crate) fn append(
        &mut self,
        record: &BlobRecord<'_>,
        index: &mut MemIndex,
    ) -> Result<(), Error> {
        let is_full = |pack: &OpenPack| !pack.builder.has_room_for(record);
        if self.open.as_ref().is_some_and(is_full) {
            self.close_pack(index)?;
        }
        let mut pack = match self.open.take() {
            Some(pack) => pack,
            None => OpenPack::create(self.repository, index)?,
        };
        pack.append(record, index)?;
        let target_len = self.repository.config().target_pack_size().into();
        let is_complete = pack.builder.file_len() >= target_len
            || self.unindexed_blobs + pack.blob_count >= self.max_unindexed_blobs;
        self.open = Some(pack);
        if is_complete {
            self.close_pack(index)?;
        }
        Ok(())
    }

    /// Publishes everything written so far.
    pub(crate) fn finish(&mut self, index: &mut MemIndex) -> Result<(), Error> {
        self.close_pack(index)?;
        self.publish_index()
    }

    fn close_pack(&mut self, index: &mut MemIndex) -> Result<(), Error> {
        let Some(pack) = self.open.take() else {
            return Ok(());
        };
        let key = pack.key;
        let pack = pack.publish(self.repository)?;
        index.finish_pack(key, pack.file_len());

        if self.index_len + pack.encoded_len() > self.max_index_len {
            self.publish_index()?;
        }
        self.unindexed_len += pack.file_len();
        self.unindexed_blobs += pack.entries().len();
        self.index_len += pack.encoded_len();
        self.unindexed.push(pack);
        if self.unindexed_len >= self.index_interval
            || self.unindexed_blobs >= self.max_unindexed_blobs
        {
            self.publish_index()?;
        }
        Ok(())
    }

    fn publish_index(&mut self) -> Result<(), Error> {
        if self.unindexed.is_empty() {
            return Ok(());
        }
        let packs = std::mem::take(&mut self.unindexed);
        let names: Vec<_> = packs.iter().map(|it| ObjectName::Pack(it.id())).collect();
        self.make_durable(&names)?;
        self.unindexed_len = 0;
        self.unindexed_blobs = 0;
        self.index_len = EMPTY_INDEX_LEN;
        let id = random_id()?;
        let name = ObjectName::Index(id);
        let index = Index::new(self.repository.id(), id, vec![], packs)
            .map_err(|error| Error::format(name, error))?;
        files::publish_file(self.repository.storage(), &id, &name, &index.encode())?;
        self.make_durable(&[name])
    }

    fn make_durable(&self, published: &[ObjectName]) -> Result<(), Error> {
        if !self.is_durable {
            return Ok(());
        }
        let storage = self.repository.storage();
        let mut names = published.iter();
        names.try_for_each(|name| files::sync_published(storage, name))?;
        files::sync_names(storage, published)
    }
}

/// A pack under `tmp/`.
struct OpenPack {
    id: ObjectId,
    key: PackKey,
    builder: PackBuilder,
    blob_count: usize,
    file: Box<dyn TmpFile>,
    /// Bytes written to the file, which is where the next record starts.
    len: u64,
    /// Bytes to be written next. Kept to reuse the memory.
    buffer: Vec<u8>,
}

impl OpenPack {
    fn create(repository: &Repository, index: &mut MemIndex) -> Result<Self, Error> {
        let id = random_id()?;
        let mut buffer = Vec::new();
        let builder = PackBuilder::start(FileHeader::new(repository.id(), id), &mut buffer);
        let mut pack = Self {
            id,
            key: index.start_pack(id),
            builder,
            blob_count: 0,
            file: files::create_tmp(repository.storage(), &id)?,
            len: 0,
            buffer,
        };
        pack.write_buffer()?;
        Ok(pack)
    }

    fn append(&mut self, record: &BlobRecord<'_>, index: &mut MemIndex) -> Result<(), Error> {
        let entry = PackEntry {
            offset: u32::try_from(self.len).expect("a pack has at most 1 GiB"),
            info: *record.info(),
        };
        self.builder
            .append(record, &mut self.buffer)
            .map_err(|error| Error::format(ObjectName::Pack(self.id), error))?;
        self.write_buffer()?;
        index.insert(self.key, &entry);
        self.blob_count += 1;
        Ok(())
    }

    fn write_buffer(&mut self) -> Result<(), Error> {
        files::write(self.file.as_mut(), &self.buffer)?;
        self.len += self.buffer.len() as u64;
        self.buffer.clear();
        Ok(())
    }

    fn publish(self, repository: &Repository) -> Result<IndexedPack, Error> {
        let Self {
            id,
            builder,
            mut file,
            mut buffer,
            ..
        } = self;
        let name = ObjectName::Pack(id);
        let entries = builder.finish(&mut buffer);
        files::write(file.as_mut(), &buffer)?;
        files::publish_tmp(repository.storage(), file, &id, &name)?;
        IndexedPack::new(id, entries, repository.config().chunk_size())
            .map_err(|error| Error::format(name, error))
    }
}

#[cfg(test)]
mod tests;
