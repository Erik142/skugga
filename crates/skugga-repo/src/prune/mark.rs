//! Finding everything that the backups refer to.

use std::collections::HashMap;

use skugga_format::blob::{BlobId, BlobType};
use skugga_format::header::ObjectId;
use skugga_format::region_map::RegionMap;

use super::cleanup::IndexFiles;
use super::copies::Copies;
use crate::cancel::CancelToken;
use crate::check::{MapUse, Region, WRONG_CHUNK_LEN, WalkedMaps};
use crate::error::{Error, MissingObject, Remedy};
use crate::mem_index::{EntryKey, MemIndex};
use crate::reader::{blame_file, expect_pack, missing_blob, read_index};
use crate::repository::{Repository, files};
use crate::storage::{ObjectKind, ObjectName};
use crate::versions::expect_known;

/// Loads all index files in force, of which none may be unusable: blobs that only it lists would
/// count as missing, and packs that it lists as leftovers. Also returns what the files
/// say.
pub(super) fn load_index(repository: &Repository) -> Result<(MemIndex, IndexFiles), Error> {
    let files = files::list_files(repository.storage(), ObjectKind::Index)?;
    let ids: Vec<_> = files.into_iter().map(|(id, _)| id).collect();
    let mut unusable = HashMap::new();
    let mut index_files = IndexFiles::default();
    let index = MemIndex::load(&ids, |id| {
        let index = read_index(repository, id)?;
        if let Ok(index) = &index {
            expect_known(index.minor_version())?;
        }
        let index = index.inspect(|index| index_files.add(id, index));
        Ok(index.map_err(|error| unusable.insert(id, error)).ok())
    })?;
    // One of another repository must not be deleted either because this one supersedes it.
    let is_foreign = |(_, error): &(_, &Error)| matches!(error, Error::Foreign { .. });
    let foreign = unusable.iter().filter(is_foreign).map(|(id, _)| id).min();
    let first = foreign.or(index.damaged().iter().min()).copied();
    match first.and_then(|id| Some((id, unusable.remove(&id)?))) {
        Some((id, error)) => Err(Obstacle::new(file(ObjectName::Index(id)), error).stop(None)),
        None => {
            index_files.ids = ids;
            Ok((index, index_files))
        }
    }
}

const fn file(name: ObjectName) -> MissingObject {
    MissingObject::File(name)
}

/// The object because of which nothing can be pruned, and what to do about it.
struct Obstacle {
    object: MissingObject,
    error: Error,
    remedy: Remedy,
}

impl Obstacle {
    fn new(object: MissingObject, error: Error) -> Self {
        let remedy = match (&error, object) {
            (Error::Unsupported { .. }, _) => Remedy::UseNewerVersion,
            (Error::Storage { .. }, _) => Remedy::RestoreAccess,
            (Error::Foreign { .. }, _) => Remedy::MoveForeignFile,
            (_, MissingObject::Blob(_) | MissingObject::File(ObjectName::Index(_))) => {
                Remedy::RebuildIndex
            }
            _ => Remedy::ForgetBackup,
        };
        Self {
            object,
            error,
            remedy,
        }
    }

    fn stop(self, backup: Option<ObjectId>) -> Error {
        Error::PruneStopped {
            object: self.object,
            backup,
            remedy: self.remedy,
            source: Box::new(self.error),
        }
    }
}

/// Stops because the map of a region does not fit the manifest.
fn misfit(region: &Region<'_>, error: Error) -> Error {
    let object = file(ObjectName::Manifest(region.backup()));
    Obstacle::new(object, error).stop(Some(region.backup()))
}

/// Fails if something has the name of a manifest but is no file. What such a backup needs would
/// count as dead.
pub(super) fn expect_regular_manifests(repository: &Repository) -> Result<(), Error> {
    let found = files::list_irregular(repository.storage(), ObjectKind::Manifest)?;
    let Some(name) = found.into_iter().min() else {
        return Ok(());
    };
    let backup = match name {
        ObjectName::Manifest(id) => Some(id),
        _ => None,
    };
    let obstacle = Obstacle {
        object: file(name),
        error: files::not_regular(),
        remedy: Remedy::ReplaceLink,
    };
    Err(obstacle.stop(backup))
}

/// Chooses a kept copy for each blob that a backup refers to, and reads all maps.
pub(super) struct Marker<'a, 'r> {
    pub(super) repository: &'r Repository,
    pub(super) cancel: &'r CancelToken,
    pub(super) copies: &'a mut Copies<'r>,
    pub(super) walked: WalkedMaps,
}

impl Marker<'_, '_> {
    /// Fails with [`Error::PruneStopped`] if anything that the backup needs is not there.
    pub(super) fn mark(&mut self, backup: ObjectId) -> Result<(), Error> {
        self.cancel.check()?;
        let manifest = match self.repository.manifest(&backup) {
            Ok(manifest) => manifest,
            Err(error) => {
                let error = blame_file(self.repository, error)?;
                let object = file(ObjectName::Manifest(backup));
                return Err(Obstacle::new(object, error).stop(Some(backup)));
            }
        };
        expect_known(manifest.minor_version())?;
        let chunk_size = self.repository.config().chunk_size();
        Region::all_of(&manifest, chunk_size).try_for_each(|region| self.mark_region(&region))
    }

    fn mark_region(&mut self, region: &Region<'_>) -> Result<(), Error> {
        self.cancel.check()?;
        let map = self.keep(region.backup(), region.map_id, None)?;
        let map_use = MapUse::new(map, region);
        if !self.walked.insert(map_use) {
            return Ok(());
        }
        let map = match self.walked.take_last(&map_use) {
            // What it refers to was kept then.
            Some(map) => region
                .check_omitted(&map)
                .map(|()| map)
                .map_err(|error| misfit(region, error))?,
            None => self.keep_chunks(region, map)?,
        };
        self.walked.keep(&map_use, map);
        Ok(())
    }

    /// Reads a map and keeps the chunks in it.
    fn keep_chunks(&mut self, region: &Region<'_>, map: EntryKey) -> Result<RegionMap, Error> {
        let raw = self.read_map(region.backup(), map)?;
        let map = region
            .parse_map(&raw)
            .map_err(|error| misfit(region, error))?;
        for (id, len) in region.data(&map) {
            self.keep(region.backup(), id, Some(len))?;
        }
        Ok(map)
    }

    fn read_map(&mut self, backup: ObjectId, map: EntryKey) -> Result<Vec<u8>, Error> {
        if let Some(raw) = self.copies.read_kept(map)? {
            return Ok(raw);
        }
        let location = self.copies.index.location(map);
        // The kept copy was tried, so there is an error for its pack.
        let error = self.copies.damage.remove(&location.pack);
        let error = error.unwrap_or_else(|| missing_blob(&location.entry.info.id));
        let object = file(ObjectName::Pack(location.pack));
        Err(Obstacle::new(object, error).stop(Some(backup)))
    }

    /// A chunk has a length, a map has none that is known.
    fn keep(&mut self, backup: ObjectId, id: &BlobId, len: Option<u64>) -> Result<EntryKey, Error> {
        let blob_type = len.map_or(BlobType::Map, |_| BlobType::Data);
        match self.copies.keep(id, blob_type, len) {
            Some(kept) => Ok(kept),
            None => {
                let mut obstacle = self.why_unusable(id, blob_type);
                obstacle.error = blame_file(self.repository, obstacle.error)?;
                Err(obstacle.stop(Some(backup)))
            }
        }
    }

    /// Why no copy of a blob can be kept.
    fn why_unusable(&self, id: &BlobId, blob_type: BlobType) -> Obstacle {
        let index = &self.copies.index;
        let copies = index.candidates(id, blob_type);
        if let Some(&copy) = copies.first() {
            let object = ObjectName::Pack(index.location(copy).pack);
            let detail = WRONG_CHUNK_LEN;
            return Obstacle::new(file(object), Error::Corrupt { object, detail });
        }
        let copies = index.copies(id, blob_type).into_iter();
        let first = copies
            .map(|key| index.location(key))
            .min_by_key(|it| it.pack);
        let Some(copy) = first else {
            return Obstacle::new(MissingObject::Blob(*id), missing_blob(id));
        };
        let object = file(ObjectName::Pack(copy.pack));
        let (error, remedy) = match expect_pack(self.repository, copy.pack, copy.pack_len) {
            // A pack that a link leads to is not listed, and nothing may rely on it.
            Ok(()) => (files::not_regular(), Remedy::ReplaceLink),
            Err(error @ (Error::Missing { .. } | Error::Corrupt { .. })) => {
                (error, Remedy::BackUpAgain)
            }
            Err(error) => return Obstacle::new(object, error),
        };
        Obstacle {
            object,
            error,
            remedy,
        }
    }
}
