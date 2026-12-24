//! Publishing a manifest, the step that makes a backup exist.

use imgtool_format::FormatError;
use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::config::ChunkSize;
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{Manifest, ManifestContent, Stream};
use imgtool_format::region_map::{CHUNKS_PER_REGION, Chunk, RegionMap};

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
        check_references(&manifest, &blobs, cancel)?;
        cancel.check()?;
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
    files::sync_published(repository.storage(), &ObjectName::Manifest(*id))?;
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
    let chunk_size = blobs.repository.config().chunk_size();
    let shape = stream
        .region_shape(region, chunk_size)
        .expect("a valid manifest has one map for each region of a stream");
    let map = RegionMap::parse(&raw, &shape).map_err(unfit_map)?;
    let first_chunk = region as u64 * u64::from(CHUNKS_PER_REGION);
    for (position, chunk) in (first_chunk..).zip(map.chunks()) {
        if let Chunk::Data(id) = chunk {
            blobs.expect_stored(id, BlobType::Data)?;
            expect_raw_len(id, chunk_len(stream, position, chunk_size), blobs)?;
        }
    }
    Ok(())
}

/// The length of a chunk of a stream. Only the last one can be shorter than the others.
fn chunk_len(stream: &Stream, position: u64, chunk_size: ChunkSize) -> u64 {
    let chunk_size = u64::from(chunk_size.bytes());
    // The map fits the stream, so the chunk starts before the end of the stream.
    chunk_size.min(stream.len - position * chunk_size)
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

/// The bytes of the map match its id, so it is not damaged: the caller stored a wrong one.
fn unfit_map(error: FormatError) -> Error {
    match error {
        FormatError::InvalidArgument { detail } | FormatError::Corrupt { detail } => {
            Error::InvalidArgument { detail }
        }
        FormatError::Unsupported { what } => Error::Unsupported { what },
    }
}
