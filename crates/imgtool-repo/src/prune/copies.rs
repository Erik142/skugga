//! The copies of all blobs, and which of them the repository relies on.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use imgtool_format::blob::{BlobId, BlobInfo, BlobType};
use imgtool_format::header::ObjectId;

use crate::error::Error;
use crate::mem_index::{BlobLocation, EntryKey, EntrySet, MemIndex};
use crate::reader::{blame_file, read_at};
use crate::repository::{Repository, files};
use crate::storage::{ObjectName, ReadFile};

/// Each live blob has exactly one kept copy. All other copies count as dead, also if they are
/// intact, so that duplicates are not kept forever.
pub(super) struct Copies<'r> {
    repository: &'r Repository,
    pub(super) index: MemIndex,
    kept: EntrySet,
    /// Copies that were read and are unusable.
    bad: EntrySet,
    /// Copies that were read and are intact.
    intact: EntrySet,
    /// All copies of live blobs that have no intact one.
    lost: EntrySet,
    /// The first problem found in each pack.
    pub(super) damage: BTreeMap<ObjectId, Error>,
    /// The pack that was read last, so that it need not be opened for each of its blobs.
    open: Option<(ObjectId, Box<dyn ReadFile>)>,
}

/// How much of a pack is needed.
#[derive(Debug, Default)]
pub(super) struct Usage {
    /// The stored bytes of all blobs, and of the kept copies.
    pub(super) len: u64,
    pub(super) kept_len: u64,
    pub(super) has_kept: bool,
    /// Whether there is a bad copy of a blob that has an intact one elsewhere.
    pub(super) has_replaced: bool,
    /// Whether there is a copy of a live blob that has no intact one.
    pub(super) has_lost: bool,
}

impl<'r> Copies<'r> {
    pub(super) fn new(repository: &'r Repository, index: MemIndex) -> Self {
        Self {
            repository,
            kept: EntrySet::new(&index),
            bad: EntrySet::new(&index),
            intact: EntrySet::new(&index),
            lost: EntrySet::new(&index),
            index,
            damage: BTreeMap::new(),
            open: None,
        }
    }

    /// Chooses the copy of a live blob that stays, unless that was done before. The length is
    /// that of the content, if it is known. Returns `None` if no copy can be used.
    ///
    /// Nothing is read, so the choice depends only on the packs. See [`MemIndex::candidates`].
    pub(super) fn keep(
        &mut self,
        id: &BlobId,
        blob_type: BlobType,
        len: Option<u64>,
    ) -> Option<EntryKey> {
        let mut candidates = self.index.candidates(id, blob_type);
        candidates.retain(|&key| len.is_none_or(|len| self.raw_len(key) == len));
        let mut chosen = candidates.iter().copied();
        let kept = chosen.find(|&key| self.kept.contains(key));
        let kept = kept.or(candidates.first().copied())?;
        self.kept.insert(kept);
        Some(kept)
    }

    fn raw_len(&self, key: EntryKey) -> u64 {
        self.index.location(key).entry.info.raw_len.into()
    }

    /// Reads a kept copy and returns its content. If it is bad, an intact copy takes its place.
    /// Returns `None` if there is none.
    pub(super) fn read_kept(&mut self, kept: EntryKey) -> Result<Option<Vec<u8>>, Error> {
        let info = self.index.location(kept).entry.info;
        let mut copies = self.index.candidates(&info.id, info.blob_type);
        copies.retain(|&key| key != kept && self.raw_len(key) == u64::from(info.raw_len));
        copies.insert(0, kept);
        copies.retain(|&key| !self.bad.contains(key));
        let read = |key| self.read(key).transpose().map(|raw| Ok((key, raw?)));
        let Some((intact, raw)) = copies.into_iter().find_map(read).transpose()? else {
            return Ok(None);
        };
        self.kept.remove(kept);
        self.kept.insert(intact);
        Ok(Some(raw))
    }

    /// Whether all copies of a blob but the kept one can be deleted, because the blob is dead or
    /// the kept copy was read and is intact.
    pub(super) fn is_replaced(&mut self, blob: &BlobInfo) -> Result<bool, Error> {
        let mut kept = self.index.copies(&blob.id, blob.blob_type);
        kept.retain(|&key| self.kept.contains(key));
        let mut is_replaced = true;
        for key in kept {
            is_replaced &= self.is_kept_intact(key)?;
        }
        Ok(is_replaced)
    }

    /// Whether there is an intact copy, which then is the kept one. Reads each copy once.
    pub(super) fn is_kept_intact(&mut self, kept: EntryKey) -> Result<bool, Error> {
        if self.intact.contains(kept) {
            return Ok(true);
        }
        if self.lost.contains(kept) {
            return Ok(false);
        }
        let is_intact = self.read_kept(kept)?.is_some();
        if !is_intact {
            self.lose(kept);
        }
        Ok(is_intact)
    }

    fn lose(&mut self, kept: EntryKey) {
        let info = self.index.location(kept).entry.info;
        for key in self.index.copies(&info.id, info.blob_type) {
            self.lost.insert(key);
        }
    }

    /// Returns `None` for a bad copy. Fails only if the whole storage did.
    fn read(&mut self, key: EntryKey) -> Result<Option<Vec<u8>>, Error> {
        let copy = self.index.location(key);
        let content = self.read_record(&copy);
        match content.and_then(|record| self.decode(&copy, &record)) {
            Ok(content) => {
                self.intact.insert(key);
                Ok(Some(content))
            }
            Err(error) => {
                let error = blame_file(self.repository, error)?;
                self.bad.insert(key);
                self.damage.entry(copy.pack).or_insert(error);
                Ok(None)
            }
        }
    }

    fn read_record(&mut self, copy: &BlobLocation) -> Result<Vec<u8>, Error> {
        let name = ObjectName::Pack(copy.pack);
        let mut file = match self.open.take() {
            Some((pack, file)) if pack == copy.pack => file,
            _ => files::open_file(self.repository.storage(), &name)?,
        };
        // The index only accepts lengths within the limits, at most a few MiB.
        let mut record = vec![0; copy.entry.info.record_len() as usize];
        read_at(file.as_mut(), name, copy.entry.offset.into(), &mut record)?;
        self.open = Some((copy.pack, file));
        Ok(record)
    }

    /// Returns the content after checking it.
    fn decode(&self, copy: &BlobLocation, record: &[u8]) -> Result<Vec<u8>, Error> {
        let chunk_size = self.repository.config().chunk_size();
        let content = copy.entry.decode_blob(record, chunk_size);
        content.map_err(|error| Error::format(ObjectName::Pack(copy.pack), error))
    }

    /// Reads the whole record of a copy that was intact before, and checks it again.
    pub(super) fn checked_record(&mut self, key: EntryKey) -> Result<Vec<u8>, Error> {
        let copy = self.index.location(key);
        let record = self.read_record(&copy)?;
        self.decode(&copy, &record)?;
        Ok(record)
    }

    /// How much of each pack is needed. Takes the packs that exist and their lengths.
    pub(super) fn usage(&self, packs: &BTreeMap<ObjectId, u64>) -> BTreeMap<ObjectId, Usage> {
        let mut usage = BTreeMap::<_, Usage>::new();
        let copies = self.index.keys().map(|key| (key, self.index.location(key)));
        // An index may list a pack with another length.
        for (key, copy) in copies.filter(|(_, it)| packs.get(&it.pack).copied() == it.pack_len) {
            let len = u64::from(copy.entry.info.stored_len);
            let is_kept = self.kept.contains(key);
            let usage = usage.entry(copy.pack).or_default();
            usage.len += len;
            usage.kept_len += len * u64::from(is_kept);
            usage.has_kept |= is_kept;
            let is_lost = self.lost.contains(key);
            usage.has_lost |= is_lost;
            usage.has_replaced |= !is_lost && self.bad.contains(key);
        }
        usage
    }

    /// The kept copies in these packs, in the order in which they are stored.
    pub(super) fn kept_in(&self, packs: &BTreeSet<ObjectId>) -> Vec<EntryKey> {
        let kept = self.index.keys().filter(|&key| self.kept.contains(key));
        kept.filter(|&key| packs.contains(&self.index.location(key).pack))
            .collect()
    }

    /// The kept copies in these packs that were not read, or are bad.
    pub(super) fn unread_in(&self, packs: &BTreeSet<ObjectId>) -> Vec<EntryKey> {
        let mut kept = self.kept_in(packs);
        kept.retain(|&key| !self.intact.contains(key));
        kept
    }

    pub(super) fn has_lost(&self) -> bool {
        self.index.keys().any(|key| self.lost.contains(key))
    }

    /// The packs with a copy of this blob, if it has no intact one.
    pub(super) fn packs_of_lost(&self, id: &BlobId, blob_type: BlobType) -> Vec<ObjectId> {
        let copies = self.index.copies(id, blob_type).into_iter();
        let lost = copies.filter(|&key| self.lost.contains(key));
        lost.map(|key| self.index.location(key).pack).collect()
    }

    /// The packs with a kept copy. All others are dead.
    pub(super) fn packs_in_use(&self) -> HashSet<ObjectId> {
        let kept = self.index.keys().filter(|&key| self.kept.contains(key));
        kept.map(|key| self.index.location(key).pack).collect()
    }
}
