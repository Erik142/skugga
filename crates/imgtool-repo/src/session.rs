//! Write sessions.

use imgtool_format::blob::{Blob, BlobId, BlobInfo, BlobType};

use crate::cancel::CancelToken;
use crate::error::{Error, StorageOp};
use crate::pack_writer::PackWriter;
use crate::reader::BlobReader;
use crate::repository::{Repository, files};
use crate::storage::{LockHandle, LockMode, LockName, ObjectKind, ObjectName};

/// Settings of one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionOptions {
    /// An index is published each time new packs reach this many bytes. If the session is
    /// interrupted, later ones reuse the blobs indexed so far.
    pub index_interval: u64,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            index_interval: 8 << 30,
        }
    }
}

/// What a session has stored so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionReport {
    /// Accepted blobs, including those that were already stored.
    pub blobs_seen: u64,
    pub new_data_blobs: u64,
    pub new_map_blobs: u64,
    /// Total size of the new blobs, uncompressed.
    pub raw_bytes: u64,
    /// Total size of the new blobs as stored, without the overhead of the pack format.
    pub stored_bytes: u64,
}

impl SessionReport {
    fn add_new(&mut self, info: &BlobInfo) {
        match info.blob_type {
            BlobType::Data => self.new_data_blobs += 1,
            BlobType::Map => self.new_map_blobs += 1,
        }
        self.raw_bytes += u64::from(info.raw_len);
        self.stored_bytes += u64::from(info.stored_len);
    }
}

/// The only writer of a repository, from taking the writer lock until
/// [`commit`](Self::commit) or drop.
///
/// Dropping a session without a commit creates no backup.
pub struct Session<'r> {
    pub(crate) blobs: BlobReader<'r>,
    pub(crate) packs: PackWriter<'r>,
    pub(crate) lock: Box<dyn LockHandle>,
    pub(crate) ended: bool,
    report: SessionReport,
}

impl Repository {
    /// Starts writing. Fails with [`Error::Locked`] while another session is open.
    pub fn start_session(&self, options: &SessionOptions) -> Result<Session<'_>, Error> {
        let lock = self
            .storage()
            .lock(LockName::Writer, LockMode::Exclusive)
            .map_err(|source| Error::storage(StorageOp::Lock, source))?
            .ok_or(Error::Locked)?;
        remove_leftovers(self)?;
        Ok(Session {
            blobs: BlobReader::load_for_writing(self)?,
            packs: PackWriter::new(self, options.index_interval),
            lock,
            ended: false,
            report: SessionReport::default(),
        })
    }
}

/// Removes unpublished files of interrupted sessions. The caller holds the writer lock, without
/// which they could belong to a session that is still running.
fn remove_leftovers(repository: &Repository) -> Result<(), Error> {
    let storage = repository.storage();
    for (id, _) in files::list_files(storage, ObjectKind::Tmp)? {
        storage
            .remove(&ObjectName::Tmp(id))
            .map_err(|source| Error::storage(StorageOp::Remove, source))?;
    }
    Ok(())
}

impl Session<'_> {
    /// Stores a blob unless the repository already has it, and returns its id.
    ///
    /// A blob that is empty or too large is refused with [`Error::InvalidArgument`], after which
    /// the session can still be used. Any other error ends it.
    pub fn put(
        &mut self,
        blob_type: BlobType,
        raw: &[u8],
        cancel: &CancelToken,
    ) -> Result<BlobId, Error> {
        if self.ended {
            return Err(Error::SessionEnded);
        }
        let chunk_size = self.blobs.repository.config().chunk_size();
        // The limit comes from the configuration.
        let blob = Blob::new(blob_type, raw, chunk_size)
            .map_err(|error| Error::format(ObjectName::Config, error))?;
        let result = cancel.check().and_then(|()| self.store(&blob));
        self.ended = result.is_err();
        result.map(|()| blob.id())
    }

    fn store(&mut self, blob: &Blob<'_>) -> Result<(), Error> {
        if !self.blobs.index.is_stored(&blob.id()) {
            let record = blob.compress();
            self.packs.append(&record, &mut self.blobs.index)?;
            self.report.add_new(record.info());
        }
        self.report.blobs_seen += 1;
        Ok(())
    }

    pub const fn report(&self) -> SessionReport {
        self.report
    }
}
