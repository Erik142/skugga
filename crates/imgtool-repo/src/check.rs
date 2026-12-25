//! Checking that everything a backup refers to is stored.

use std::collections::HashMap;

use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{Manifest, Stream};
use imgtool_format::region_map::{CHUNKS_PER_REGION, Chunk, RegionMap};

use crate::cancel::CancelToken;
use crate::error::Error;
use crate::mem_index::BlobLocation;
use crate::reader::{BlobReader, check_still_there, missing_blob};
use crate::repository::files;
use crate::storage::{ObjectKind, ObjectName};

/// What a blob must be at the place that refers to it.
#[derive(Clone, Copy)]
pub(crate) enum Expected {
    Map,
    /// The content of a chunk of this length.
    Chunk(u64),
}

impl Expected {
    pub(crate) const fn blob_type(self) -> BlobType {
        match self {
            Self::Map => BlobType::Map,
            Self::Chunk(_) => BlobType::Data,
        }
    }
}

/// The lengths of all pack files.
type Packs = HashMap<ObjectId, u64>;

impl BlobReader<'_> {
    /// Checks what can be known about the backup of a manifest from this repository without
    /// reading its data: each region map is valid, and each blob has an indexed copy of the
    /// right type and length in a pack that exists with the right length.
    ///
    /// Otherwise the error is [`Error::Missing`], or [`Error::Corrupt`] with the file to blame.
    /// The content of a data blob is only checked by [`read_blob`](Self::read_blob).
    ///
    /// Calls `on_region` after each region with the number of bytes that it covers. Before each
    /// region, `cancel` is checked.
    pub fn check_backup(
        &self,
        manifest: &Manifest,
        cancel: &CancelToken,
        on_region: impl FnMut(u64),
    ) -> Result<(), Error> {
        // The index was loaded before, so every pack it lists was already published.
        let packs = files::list_files(self.repository.storage(), ObjectKind::Pack)?;
        let packs: Packs = packs.into_iter().collect();
        let expect_blob = |id: &BlobId, expected| {
            self.first_usable(id, |copy| self.expect_copy(copy, expected, &packs))
                .map_err(|error| check_still_there(self.repository, error))
        };
        let references = References {
            manifest,
            blobs: self,
            cancel,
        };
        references.check(expect_blob, on_region)
    }

    fn expect_copy(
        &self,
        copy: &BlobLocation,
        expected: Expected,
        packs: &Packs,
    ) -> Result<(), Error> {
        let info = &copy.entry.info;
        if info.blob_type != expected.blob_type() {
            return Err(missing_blob(&info.id));
        }
        // Packs that links lead to can be read, but are not listed.
        if packs.get(&copy.pack).copied() != copy.pack_len {
            self.expect_pack(copy)?;
        }
        match expected {
            // It would leave a gap in the restored chunk or not fit into it.
            Expected::Chunk(len) if u64::from(info.raw_len) != len => Err(Error::Corrupt {
                object: ObjectName::Pack(copy.pack),
                detail: "the length of a data blob differs from the length of its chunk",
            }),
            Expected::Map | Expected::Chunk(_) => Ok(()),
        }
    }
}

/// Everything that a manifest refers to.
pub(crate) struct References<'a> {
    pub(crate) manifest: &'a Manifest,
    pub(crate) blobs: &'a BlobReader<'a>,
    pub(crate) cancel: &'a CancelToken,
}

impl References<'_> {
    /// Calls `expect_blob` for all region maps and all data blobs in them, and checks that the
    /// maps fit their streams. For `on_region` see [`BlobReader::check_backup`].
    pub(crate) fn check(
        &self,
        expect_blob: impl Fn(&BlobId, Expected) -> Result<(), Error>,
        mut on_region: impl FnMut(u64),
    ) -> Result<(), Error> {
        let streams = self.manifest.content().streams.iter();
        let regions = streams.flat_map(|stream| {
            let map_ids = stream.map_ids.iter().enumerate();
            map_ids.map(move |(region, map_id)| (stream, region, map_id))
        });
        for (stream, region, map_id) in regions {
            self.cancel.check()?;
            expect_blob(map_id, Expected::Map)?;
            let map = self.read_map(stream, region, map_id)?;
            let chunks = map.chunks().iter().zip(self.chunk_lens(stream, region));
            on_region(expect_chunks(chunks, &expect_blob)?);
        }
        Ok(())
    }

    fn read_map(&self, stream: &Stream, region: usize, id: &BlobId) -> Result<RegionMap, Error> {
        let raw = self.blobs.read_blob(id)?;
        let chunk_size = self.blobs.repository.config().chunk_size();
        let shape = stream
            .region_shape(region, chunk_size)
            .ok_or(Error::InvalidArgument {
                detail: "the manifest is not from this repository",
            })?;
        // The bytes of the map match its id, so the backup refers to a wrong one.
        let name = ObjectName::Manifest(self.manifest.backup_id());
        RegionMap::parse(&raw, &shape).map_err(|error| Error::format(name, error))
    }

    /// The lengths of the chunks from the start of a region to the end of the stream. Only the
    /// last one can be shorter than the others.
    fn chunk_lens(&self, stream: &Stream, region: usize) -> impl Iterator<Item = u64> {
        let chunk_size = u64::from(self.blobs.repository.config().chunk_size().bytes());
        let first_chunk = region as u64 * u64::from(CHUNKS_PER_REGION);
        let starts = (first_chunk * chunk_size..stream.len).step_by(chunk_size as usize);
        let end = stream.len;
        starts.map(move |start| chunk_size.min(end - start))
    }
}

/// Takes chunks and their lengths. Returns the sum of the lengths.
fn expect_chunks<'a>(
    chunks: impl Iterator<Item = (&'a Chunk, u64)>,
    expect_blob: impl Fn(&BlobId, Expected) -> Result<(), Error>,
) -> Result<u64, Error> {
    let mut total = 0;
    for (chunk, len) in chunks {
        match chunk {
            Chunk::Data(id) => expect_blob(id, Expected::Chunk(len))?,
            Chunk::Unused | Chunk::Zero => {}
        }
        total += len;
    }
    Ok(total)
}
