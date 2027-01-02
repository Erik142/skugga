//! Checking that everything a backup refers to is stored.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;

use skugga_format::FormatError;
use skugga_format::blob::{BlobId, BlobType};
use skugga_format::config::ChunkSize;
use skugga_format::header::ObjectId;
use skugga_format::manifest::{Manifest, Stream, StreamContent};
use skugga_format::region_map::{CHUNKS_PER_REGION, Chunk, RegionMap};

use crate::cancel::CancelToken;
use crate::error::{Error, StorageOp};
use crate::mem_index::{BlobLocation, EntryKey};
use crate::reader::{BlobReader, check_still_there, expect_pack, missing_blob};
use crate::repository::files;
use crate::storage::{ObjectKind, ObjectName};

pub(crate) const WRONG_CHUNK_LEN: &str =
    "the length of a data blob differs from the length of its chunk";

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

/// The packs from which a backup can be read, and the lengths that they must have.
#[derive(Debug)]
pub struct NeededPacks(Vec<(ObjectId, Option<u64>)>);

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
        self.find_packs(manifest, cancel, on_region).map(drop)
    }

    /// Like [`check_backup`](Self::check_backup), and returns the packs that have the blobs, for
    /// [`expect_packs`](Self::expect_packs).
    pub fn find_packs(
        &self,
        manifest: &Manifest,
        cancel: &CancelToken,
        on_region: impl FnMut(u64),
    ) -> Result<NeededPacks, Error> {
        // The index was loaded before, so every pack it lists was already published.
        let packs = match files::list_files(self.repository.storage(), ObjectKind::Pack) {
            // A link in place of `packs/` is not listed, but reading may follow it. Each pack is
            // looked up then.
            Err(Error::Storage { source, .. }) if source.kind() == ErrorKind::NotADirectory => {
                Packs::new()
            }
            packs => packs?.into_iter().collect(),
        };
        let needed = RefCell::new(HashSet::new());
        let expect_blob = |id: &BlobId, expected| {
            let pack = self.first_usable(id, |copy| self.expect_copy(copy, expected, &packs));
            let pack = pack.map_err(|error| check_still_there(self.repository, error))?;
            needed.borrow_mut().insert(pack);
            Ok(())
        };
        let references = References {
            manifest,
            blobs: self,
            cancel,
        };
        references.check(expect_blob, on_region)?;
        let mut needed: Vec<_> = needed.into_inner().into_iter().collect();
        needed.sort_unstable();
        Ok(NeededPacks(needed))
    }

    /// Checks again that these packs exist with the right length, which asks the storage once for
    /// each. They can be gone if the storage has changed since.
    pub fn expect_packs(&self, packs: &NeededPacks, cancel: &CancelToken) -> Result<(), Error> {
        for &(pack, len) in &packs.0 {
            cancel.check()?;
            expect_pack(self.repository, pack, len)
                .map_err(|error| check_still_there(self.repository, error))?;
        }
        Ok(())
    }

    /// The first pack of the index that is a link or something else than a regular file, whatever
    /// backup needs it. Asks the storage once for each pack.
    pub fn find_irregular_pack(&self, cancel: &CancelToken) -> Result<Option<ObjectName>, Error> {
        let storage = self.repository.storage();
        let is_irregular = |name: &ObjectName| {
            cancel.check()?;
            let result = storage.is_irregular(name);
            result.map_err(|source| Error::storage(StorageOp::Len, source))
        };
        let packs = self.index.packs().map(|(pack, _)| ObjectName::Pack(pack));
        let mut found = packs.map(|name| Ok(is_irregular(&name)?.then_some(name)));
        found.find_map(Result::transpose).transpose()
    }

    /// Returns the pack of the copy and its length.
    fn expect_copy(
        &self,
        copy: &BlobLocation,
        expected: Expected,
        packs: &Packs,
    ) -> Result<(ObjectId, Option<u64>), Error> {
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
                detail: WRONG_CHUNK_LEN,
            }),
            Expected::Map | Expected::Chunk(_) => Ok((copy.pack, copy.pack_len)),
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
        let chunk_size = self.blobs.repository.config().chunk_size();
        for region in Region::all_of(self.manifest, chunk_size) {
            self.cancel.check()?;
            expect_blob(region.map_id, Expected::Map)?;
            let map = region.parse_map(&self.blobs.read_blob(region.map_id)?)?;
            on_region(expect_chunks(region.chunks(&map), &expect_blob)?);
        }
        Ok(())
    }
}

/// The part of a stream that one map describes.
#[derive(Debug, Clone, Copy)]
pub struct Region<'a> {
    manifest: &'a Manifest,
    pub stream: &'a Stream,
    number: usize,
    pub map_id: &'a BlobId,
    chunk_size: ChunkSize,
}

impl<'a> Region<'a> {
    /// The regions of all streams of a manifest.
    pub fn all_of(manifest: &'a Manifest, chunk_size: ChunkSize) -> impl Iterator<Item = Self> {
        let streams = manifest.content().streams.iter();
        streams.flat_map(move |stream| {
            let map_ids = stream.map_ids.iter().enumerate();
            map_ids.map(move |(number, map_id)| Self {
                manifest,
                stream,
                number,
                map_id,
                chunk_size,
            })
        })
    }

    pub(crate) const fn backup(&self) -> ObjectId {
        self.manifest.backup_id()
    }

    /// Takes the content of the blob [`map_id`](Self::map_id). Whether an unusable map is damaged
    /// or from a newer version depends on the manifest, so backups that share it can differ.
    pub fn parse_map(&self, raw: &[u8]) -> Result<RegionMap, Error> {
        let place = (self.stream, self.number);
        let map = self.manifest.parse_map(raw, place, self.chunk_size);
        map.map_err(|error| self.blame_backup(error))
    }

    /// Checks a map that was parsed for another region with the same [`MapLayout`].
    pub(crate) fn check_omitted(&self, map: &RegionMap) -> Result<(), Error> {
        let place = (self.stream, self.number);
        let checked = self.manifest.check_omitted(map, place, self.chunk_size);
        checked.map_err(|error| self.blame_backup(error))
    }

    /// The bytes of the map match its id, so the backup refers to a wrong one.
    fn blame_backup(&self, error: FormatError) -> Error {
        Error::format(ObjectName::Manifest(self.backup()), error)
    }

    /// The chunks of the map of this region with their lengths. They follow each other from
    /// [`start`](Self::start).
    pub fn chunks<'m>(&self, map: &'m RegionMap) -> impl Iterator<Item = (&'m Chunk, u64)> {
        map.chunks().iter().zip(self.chunk_lens())
    }

    /// The stored chunks of the map of this region with their lengths.
    pub(crate) fn data<'m>(&self, map: &'m RegionMap) -> impl Iterator<Item = (&'m BlobId, u64)> {
        self.chunks(map).filter_map(|(chunk, len)| match chunk {
            Chunk::Data(id) => Some((id, len)),
            Chunk::Unused | Chunk::Zero => None,
        })
    }

    /// The lengths of the chunks from the start of the region to the end of the stream. Only the
    /// last one can be shorter than the others.
    fn chunk_lens(&self) -> impl Iterator<Item = u64> + use<> {
        let chunk_size = u64::from(self.chunk_size.bytes());
        let end = self.stream.len;
        let starts = (self.start()..end).step_by(chunk_size as usize);
        starts.map(move |start| chunk_size.min(end - start))
    }

    /// In bytes from the start of the stream.
    #[must_use]
    pub fn start(&self) -> u64 {
        self.number as u64 * self.max_len()
    }

    const fn max_len(&self) -> u64 {
        CHUNKS_PER_REGION as u64 * self.chunk_size.bytes() as u64
    }

    /// Bytes that the map describes.
    pub(crate) fn len(&self) -> u64 {
        let rest = self.stream.len.saturating_sub(self.start());
        rest.min(self.max_len())
    }
}

/// A map, named by one copy, and the parameters with which it is parsed. Backups share maps, and
/// one that fits one region need not fit another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MapLayout {
    map: EntryKey,
    len: u64,
    allocation_unit: u32,
    all_used: bool,
}

/// What a map must describe in one region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct MapUse {
    pub(crate) layout: MapLayout,
    /// Of the ranges that must be unused. They can take up as much memory as the manifest.
    omitted: [u8; 32],
}

impl MapUse {
    pub(crate) fn new(map: EntryKey, region: &Region<'_>) -> Self {
        let Region {
            manifest,
            stream,
            number,
            chunk_size,
            ..
        } = *region;
        Self {
            layout: MapLayout {
                map,
                len: region.len(),
                allocation_unit: stream.allocation_unit.bytes(),
                all_used: stream.content == StreamContent::AllSectors,
            },
            omitted: manifest.omitted_digest((stream, number), chunk_size),
        }
    }
}

/// The maps that were walked, each in all its uses.
#[derive(Debug, Default)]
pub(crate) struct WalkedMaps {
    uses: HashSet<MapUse>,
    /// Regions that differ only in what was left out often follow each other, and share a map
    /// that is expensive to parse.
    last: Option<(MapLayout, RegionMap)>,
}

impl WalkedMaps {
    /// Returns whether the use is new.
    pub(crate) fn insert(&mut self, map_use: MapUse) -> bool {
        self.uses.insert(map_use)
    }

    pub(crate) fn remove(&mut self, map_use: &MapUse) {
        self.uses.remove(map_use);
    }

    /// The last map that was kept, if it is the one of this use. It was not compared with what
    /// was left out here.
    pub(crate) fn take_last(&mut self, map_use: &MapUse) -> Option<RegionMap> {
        let last = self.last.take_if(|(layout, _)| *layout == map_use.layout);
        last.map(|(_, map)| map)
    }

    pub(crate) fn keep(&mut self, map_use: &MapUse, map: RegionMap) {
        self.last = Some((map_use.layout, map));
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
