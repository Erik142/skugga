//! Write sessions.

use skugga_format::blob::{Blob, BlobId, BlobInfo, BlobRecord, BlobType, CompressedBlob};

use crate::cancel::CancelToken;
use crate::error::{Error, StorageOp};
use crate::mem_index::{EntryKey, EntrySet};
use crate::pack_writer::PackWriter;
use crate::reader::{BlobReader, DamagedIndex, blame_file};
use crate::repository::Repository;
use crate::storage::{LockHandle, LockMode, LockName, ObjectName};
pub use crate::tombstones::UnusableTombstone;
use crate::versions::expect_known;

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
    checks: Checks,
}

/// Reading stored blobs before they are reused, which is needed while a tombstone is unusable:
/// it may list packs with damaged blobs.
struct Checks {
    unusable: Vec<UnusableTombstone>,
    /// Copies that were read, so that none is read again.
    intact: EntrySet,
    bad: EntrySet,
}

impl Checks {
    /// Whether some copy that a new backup may use has the right content. Fails only if the whole
    /// storage did.
    fn find_intact(&mut self, blobs: &BlobReader<'_>, id: &BlobId) -> Result<bool, Error> {
        let copies = blobs.index.reusable_copies(id);
        if copies.iter().any(|&copy| self.intact.contains(copy)) {
            return Ok(true);
        }
        let mut found = false;
        for copy in copies {
            found = found || self.check(blobs, copy)?;
        }
        Ok(found)
    }

    /// Whether a copy that was not found intact before is so. Reads it once.
    fn check(&mut self, blobs: &BlobReader<'_>, copy: EntryKey) -> Result<bool, Error> {
        if self.bad.contains(copy) {
            return Ok(false);
        }
        let Err(error) = blobs.read_copy(&blobs.index.location(copy)) else {
            self.intact.insert(copy);
            return Ok(true);
        };
        blame_file(blobs.repository, error)?;
        self.bad.insert(copy);
        Ok(false)
    }
}

impl Repository {
    /// Starts writing. Fails with [`Error::Locked`] while another session is open, and with
    /// [`Error::Unsupported`] if a newer program with a higher minor version of the format
    /// created the repository, or one with a higher major version wrote a tombstone. A
    /// tombstone with a higher minor version is honoured; only deleting refuses it.
    pub fn start_session(&self, options: &SessionOptions) -> Result<Session<'_>, Error> {
        let lock = self.lock_for_writing()?;
        // Without the lock, the files could belong to a session that is still running.
        self.storage()
            .clear_tmp()
            .map_err(|source| Error::storage(StorageOp::Remove, source))?;
        let (blobs, unusable) = BlobReader::load_for_writing(self)?;
        let checks = Checks {
            unusable,
            intact: EntrySet::new(&blobs.index),
            bad: EntrySet::new(&blobs.index),
        };
        Ok(Session {
            blobs,
            packs: PackWriter::new(self, options.index_interval),
            lock,
            ended: false,
            report: SessionReport::default(),
            checks,
        })
    }

    /// Takes the writer lock, unless this version must not write to the repository because it
    /// could drop information it does not know (format.md section 10).
    pub(crate) fn lock_for_writing(&self) -> Result<Box<dyn LockHandle>, Error> {
        expect_known(self.config().minor_version())?;
        // Taking the lock creates its file.
        self.expect_present()?;
        let lock = self
            .storage()
            .lock(LockName::Writer, LockMode::Exclusive)
            .map_err(|source| Error::storage(StorageOp::Lock, source))?
            .ok_or(Error::Locked)?;
        // Sessions, forget, prune and retiring damaged packs all come through here.
        self.storage().start_operation();
        Ok(lock)
    }
}

impl Session<'_> {
    /// Whether a new backup can use this blob without storing it again, so that it need not be
    /// compressed. Blobs stored by this session count, but not those that are only in packs which
    /// a tombstone lists.
    ///
    /// While there are [unusable tombstones](Self::unusable_tombstones), this reads the blob when
    /// it is asked for the first time, and one that is damaged does not count. An error means that
    /// the storage failed, and ends the session.
    pub fn contains(&mut self, id: &BlobId) -> Result<bool, Error> {
        Ok(self.blobs.index.is_in_started_pack(id) || self.stored_before(id)?)
    }

    /// Like [`contains`](Self::contains), but only if the repository had the blob before the
    /// session started, so that it counts as reused and not as stored by this session.
    pub fn stored_before(&mut self, id: &BlobId) -> Result<bool, Error> {
        if self.checks.unusable.is_empty() {
            return Ok(self.blobs.index.is_stored_in_loaded_pack(id));
        }
        if self.ended {
            return Err(Error::SessionEnded);
        }
        let result = self.checks.find_intact(&self.blobs, id);
        self.ended = result.is_err();
        result
    }

    /// Index files that could not be used when the session started. What only they list is
    /// stored again.
    pub fn damaged_indexes(&self) -> &[DamagedIndex] {
        self.blobs.damaged_indexes()
    }

    /// Tombstones that could not be used when the session started. They may list packs with
    /// damaged blobs, so every stored blob is read before it is reused.
    pub fn unusable_tombstones(&self) -> &[UnusableTombstone] {
        &self.checks.unusable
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
        self.store((blob.id(), blob_type), || blob.compress(), cancel)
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
        self.store((info.id, info.blob_type), || blob.into_record(), cancel)
    }

    fn store<'a>(
        &mut self,
        (id, blob_type): (BlobId, BlobType),
        record: impl FnOnce() -> BlobRecord<'a>,
        cancel: &CancelToken,
    ) -> Result<BlobId, Error> {
        let result = cancel
            .check()
            .and_then(|()| self.add((&id, blob_type), record));
        self.ended = result.is_err();
        result.map(|()| id)
    }

    fn add<'a>(
        &mut self,
        (id, blob_type): (&BlobId, BlobType),
        record: impl FnOnce() -> BlobRecord<'a>,
    ) -> Result<(), Error> {
        if !self.can_reuse(id, blob_type)? {
            let record = record();
            self.packs.append(&record, &mut self.blobs.index)?;
            self.report.add_new(record.info());
        }
        self.report.blobs_seen += 1;
        Ok(())
    }

    /// A damaged map would only be noticed by the commit, after the whole source was read, and
    /// again in every later run. So a stored one is read before it is reused.
    fn can_reuse(&mut self, id: &BlobId, blob_type: BlobType) -> Result<bool, Error> {
        match blob_type {
            BlobType::Data => self.contains(id),
            BlobType::Map if self.blobs.index.is_in_started_pack(id) => Ok(true),
            BlobType::Map => self.checks.find_intact(&self.blobs, id),
        }
    }

    pub const fn report(&self) -> SessionReport {
        self.report
    }
}
