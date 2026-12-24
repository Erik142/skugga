//! Write sessions.

use imgtool_format::Feature;
use imgtool_format::blob::{Blob, BlobId, BlobInfo, BlobRecord, BlobType, CompressedBlob};
use imgtool_format::header::FileHeader;

use crate::cancel::CancelToken;
use crate::error::{Error, StorageOp};
use crate::pack_writer::PackWriter;
use crate::reader::{BlobReader, DamagedIndex};
use crate::repository::Repository;
use crate::storage::{LockHandle, LockMode, LockName, ObjectName};

/// Settings of one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionOptions {
    /// An index is published each time new packs reach this many bytes, or earlier if they have
    /// many small blobs. If the session is interrupted, later ones reuse the blobs indexed so
    /// far.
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
    /// Starts writing. Fails with [`Error::Locked`] while another session is open, and with
    /// [`Error::Unsupported`] if a newer program with a higher minor version of the format
    /// created the repository.
    pub fn start_session(&self, options: &SessionOptions) -> Result<Session<'_>, Error> {
        let lock = self.lock_for_writing()?;
        // Without the lock, the files could belong to a session that is still running.
        self.storage()
            .clear_tmp()
            .map_err(|source| Error::storage(StorageOp::Remove, source))?;
        Ok(Session {
            blobs: BlobReader::load_for_writing(self)?,
            packs: PackWriter::new(self, options.index_interval),
            lock,
            ended: false,
            report: SessionReport::default(),
        })
    }

    /// Takes the writer lock, unless this version must not write to the repository because it
    /// could drop information it does not know (format.md section 10).
    pub(crate) fn lock_for_writing(&self) -> Result<Box<dyn LockHandle>, Error> {
        let minor_version = self.config().minor_version();
        if minor_version > FileHeader::new(self.id(), self.id()).minor_version {
            let what = Feature::MinorVersion(minor_version);
            return Err(Error::Unsupported { what });
        }
        // Taking the lock creates its file.
        self.expect_present()?;
        self.storage()
            .lock(LockName::Writer, LockMode::Exclusive)
            .map_err(|source| Error::storage(StorageOp::Lock, source))?
            .ok_or(Error::Locked)
    }
}

impl Session<'_> {
    /// Whether the repository already has this blob, so that it need not be compressed. Blobs
    /// stored by this session count.
    pub fn contains(&self, id: &BlobId) -> bool {
        self.blobs.index.is_stored(id)
    }

    /// Whether the repository had this blob before the session started, so that it counts as
    /// reused and not as stored by this session.
    pub fn stored_before(&self, id: &BlobId) -> bool {
        self.blobs.index.is_stored_in_loaded_pack(id)
    }

    /// Index files that could not be used when the session started. What only they list is
    /// stored again.
    pub fn damaged_indexes(&self) -> &[DamagedIndex] {
        self.blobs.damaged_indexes()
    }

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
        self.store(blob.id(), || blob.compress(), cancel)
    }

    /// Like [`put`](Self::put) for a blob that was compressed before, for example by another
    /// thread.
    pub fn put_record(
        &mut self,
        blob: CompressedBlob,
        cancel: &CancelToken,
    ) -> Result<BlobId, Error> {
        if self.ended {
            return Err(Error::SessionEnded);
        }
        let info = *blob.info();
        // The caller may have used another chunk size.
        let chunk_size = self.blobs.repository.config().chunk_size();
        if info.raw_len > info.blob_type.max_raw_len(chunk_size) {
            let detail = "blob is larger than the limit";
            return Err(Error::InvalidArgument { detail });
        }
        self.store(info.id, || blob.into_record(), cancel)
    }

    fn store<'a>(
        &mut self,
        id: BlobId,
        record: impl FnOnce() -> BlobRecord<'a>,
        cancel: &CancelToken,
    ) -> Result<BlobId, Error> {
        let result = cancel.check().and_then(|()| self.add(&id, record));
        self.ended = result.is_err();
        result.map(|()| id)
    }

    fn add<'a>(
        &mut self,
        id: &BlobId,
        record: impl FnOnce() -> BlobRecord<'a>,
    ) -> Result<(), Error> {
        if !self.contains(id) {
            let record = record();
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
