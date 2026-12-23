//! Publishing a manifest, the step that makes a backup exist.

use imgtool_format::FormatError;
use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{Manifest, ManifestContent, Stream};
use imgtool_format::region_map::{Chunk, RegionMap};

use crate::cancel::CancelToken;
use crate::error::{Error, StorageOp};
use crate::reader::BlobReader;
use crate::repository::{Repository, files, random_id};
use crate::session::Session;
use crate::storage::ObjectName;

impl Session<'_> {
    /// Ends the session by creating a backup, and returns its id.
    ///
    /// Everything the manifest refers to must be stored, otherwise the commit is refused with
    /// [`Error::Missing`]. Success means that the backup was read back and checked. If only
    /// that check fails, an error is returned although the backup is listed.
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
        check_references(&manifest, &blobs, cancel)?;
        cancel.check()?;
        lock.confirm()
            .map_err(|source| Error::storage(StorageOp::ConfirmLock, source))?;
        files::publish_file(repository.storage(), &id, &name, &manifest.encode())?;

        // Frees the index before the check loads it again from the published files.
        drop(blobs);
        read_back(repository, &id)?;
        Ok(id)
    }
}

/// Checks a published backup using nothing but what is in storage.
fn read_back(repository: &Repository, id: &ObjectId) -> Result<(), Error> {
    let manifest = repository.manifest(id)?;
    let blobs = BlobReader::load_for_writing(repository)?;
    // The backup exists, so it is too late to cancel.
    check_references(&manifest, &blobs, &CancelToken::default())
}

/// Checks that all maps of a backup and all data blobs in them are stored.
fn check_references(
    manifest: &Manifest,
    blobs: &BlobReader<'_>,
    cancel: &CancelToken,
) -> Result<(), Error> {
    for stream in &manifest.content().streams {
        for (region, map_id) in stream.map_ids.iter().enumerate() {
            cancel.check()?;
            check_region(stream, region, map_id, blobs)?;
        }
    }
    Ok(())
}

fn check_region(
    stream: &Stream,
    region: usize,
    map_id: &BlobId,
    blobs: &BlobReader<'_>,
) -> Result<(), Error> {
    blobs.expect_stored(map_id, BlobType::Map)?;
    let raw = blobs.read_blob(map_id)?;
    let shape = stream
        .region_shape(region, blobs.repository.config().chunk_size())
        .expect("a valid manifest has one map for each region of a stream");
    let map = RegionMap::parse(&raw, &shape).map_err(unfit_map)?;
    for chunk in map.chunks() {
        if let Chunk::Data(id) = chunk {
            blobs.expect_stored(id, BlobType::Data)?;
        }
    }
    Ok(())
}

/// The bytes of the map match its id, so it is not damaged: the caller stored a wrong one.
fn unfit_map(error: FormatError) -> Error {
    match error {
        FormatError::InvalidArgument { detail } | FormatError::Corrupt { detail } => {
            Error::InvalidArgument { detail }
        }
        FormatError::Unsupported { what } => Error::Unsupported { what },
    }
}
