//! Publishing a manifest, the step that makes a backup exist.

use imgtool_format::blob::BlobId;
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{Manifest, ManifestContent};

use crate::cancel::CancelToken;
use crate::check::{Expected, References};
use crate::error::{Error, StorageOp};
use crate::reader::BlobReader;
use crate::repository::{Repository, files, random_id};
use crate::session::Session;
use crate::storage::ObjectName;

impl Session<'_> {
    /// Ends the session by creating a backup, and returns its id.
    ///
    /// Everything the manifest refers to must be stored, otherwise the commit is refused with
    /// [`Error::Missing`]. Success means that the backup was flushed, read back and checked. If
    /// only that fails, the backup is listed and the error is [`Error::Unverified`].
    pub fn commit(self, content: ManifestContent, cancel: &CancelToken) -> Result<ObjectId, Error> {
        let Session {
            mut blobs,
            mut packs,
            mut lock,
            ended,
            ..
        } = self;
        if ended {
            return Err(Error::SessionEnded);
        }
        cancel.check()?;
        let repository = blobs.repository;
        let id = random_id()?;
        let name = ObjectName::Manifest(id);
        let chunk_size = repository.config().chunk_size();
        let manifest = Manifest::new(repository.id(), id, content, chunk_size)
            .map_err(|error| Error::format(name, error))?;

        packs.finish(&mut blobs.index)?;
        let references = References {
            manifest: &manifest,
            blobs: &blobs,
            cancel,
        };
        references
            .check(|id, expected| expect_stored(&blobs, id, expected), |_| {})
            .map_err(|error| blame_caller(name, error))?;
        cancel.check()?;
        // A manifest must not survive a crash that what it needs does not. Also covers packs of
        // an interrupted session that this one reuses.
        files::sync_stored(repository.storage())?;
        // The lock handle may outlive the path at which the manifest is about to appear.
        repository.expect_present()?;
        lock.confirm()
            .map_err(|source| Error::storage(StorageOp::ConfirmLock, source))?;
        files::publish_file(repository.storage(), &id, &name, &manifest.encode())?;

        // Frees the index before the check loads it again from the published files.
        drop(blobs);
        confirm(repository, &id).map_err(|error| Error::Unverified {
            backup: id,
            source: Box::new(error),
        })?;
        Ok(id)
    }
}

/// Flushes a published backup and checks it using nothing but what is in storage.
fn confirm(repository: &Repository, id: &ObjectId) -> Result<(), Error> {
    let name = ObjectName::Manifest(*id);
    files::sync_published(repository.storage(), &name)?;
    files::sync_names(repository.storage(), &[name])?;
    let manifest = repository.manifest(id)?;
    let blobs = BlobReader::load(repository)?;
    // The backup exists, so it is too late to cancel.
    blobs.check_backup(&manifest, &CancelToken::default(), |_| {})
}

/// Checks that a blob is stored, which may be in a pack that this session has just written.
fn expect_stored(blobs: &BlobReader<'_>, id: &BlobId, expected: Expected) -> Result<(), Error> {
    blobs.expect_stored(id, expected.blob_type())?;
    match expected {
        Expected::Map => Ok(()),
        Expected::Chunk(len) => expect_raw_len(id, len, blobs),
    }
}

/// A blob of another length would leave a gap in the restored chunk or not fit into it.
fn expect_raw_len(id: &BlobId, len: u64, blobs: &BlobReader<'_>) -> Result<(), Error> {
    let mut copies = blobs.index.locations(id);
    if copies.any(|copy| u64::from(copy.entry.info.raw_len) == len) {
        return Ok(());
    }
    Err(Error::InvalidArgument {
        detail: "the length of a data blob differs from the length of its chunk",
    })
}

/// The manifest is not stored yet, so if it is to blame, the caller passed a wrong one.
fn blame_caller(manifest: ObjectName, error: Error) -> Error {
    match error {
        Error::Corrupt { object, detail } if object == manifest => {
            Error::InvalidArgument { detail }
        }
        error => error,
    }
}
