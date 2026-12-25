//! In-memory index from blob ids to their locations in packs.
//!
//! There is one entry for each blob of the repository, so its size decides how large a
//! repository can be (NFR-01: at most 64 bytes per blob). A `HashMap` from id to location needs
//! about 100. Here the entries lie in segments that never move or have spare room, and an
//! open-addressing hash table holds only their 4-byte positions.

mod entry_set;

use std::collections::{HashMap, HashSet};

use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::header::ObjectId;
use imgtool_format::index::{Index, IndexedPack};
use imgtool_format::pack::PackEntry;

pub(crate) use entry_set::EntrySet;

/// Entries that are allocated together.
const SEGMENT_LEN: usize = 4096;
/// Must be a power of two.
const INITIAL_SLOTS: usize = 1024;
const EMPTY_SLOT: u32 = u32::MAX;

/// Where a copy of a blob is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobLocation {
    pub pack: ObjectId,
    /// The length the pack file must have; `None` while this session still writes it.
    pub pack_len: Option<u64>,
    /// Whether the pack may be deleted soon; see [`MemIndex::retire_packs`].
    pub is_retired: bool,
    pub entry: PackEntry,
}

/// Names a pack that a session is writing. Only valid for the index that returned it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackKey(u32);

/// Names a copy of a blob. Only valid for the index that returned it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct EntryKey(u32);

#[derive(Debug)]
struct Pack {
    id: ObjectId,
    len: Option<u64>,
    /// Whether a file with this length exists, or is being written.
    exists: bool,
    /// Whether a tombstone lists it, so that it may be deleted soon.
    retired: bool,
    /// Whether it was started here, not loaded from an index file.
    started: bool,
}

impl Pack {
    /// Whether new backups may rely on the blobs in this pack.
    const fn is_reusable(&self) -> bool {
        self.exists && !self.retired
    }
}

#[derive(Debug)]
struct Entry {
    entry: PackEntry,
    pack: PackKey,
}

/// All known blobs of a repository.
#[derive(Debug)]
pub struct MemIndex {
    packs: Vec<Pack>,
    /// All segments are full except the last.
    segments: Vec<Vec<Entry>>,
    /// Positions of entries, or [`EMPTY_SLOT`]. An entry is in the first slot that was free,
    /// starting from the one its id selects. The length is a power of two.
    slots: Vec<u32>,
    len: usize,
    damaged: Vec<ObjectId>,
}

impl MemIndex {
    /// Combines the index files `ids`, ignoring those that another one supersedes.
    ///
    /// `read` returns `None` for a damaged file, which is then left out. It is called again for
    /// some files if a file turns out to be superseded after its blobs were added.
    ///
    /// No blob counts as stored until [`confirm_packs`](Self::confirm_packs) was called.
    pub fn load<E>(
        ids: &[ObjectId],
        mut read: impl FnMut(ObjectId) -> Result<Option<Index>, E>,
    ) -> Result<Self, E> {
        let mut index = Self::empty();
        let mut superseded = HashSet::new();
        let mut added = add_files(&mut index, ids, &mut superseded, &mut read)?;
        let added_count = added.len();
        added.retain(|id| !superseded.contains(id));
        if added.len() < added_count {
            // Entries cannot be removed, so start again without the superseded files.
            let damaged = std::mem::take(&mut index.damaged);
            index = Self::empty();
            index.damaged = damaged;
            add_files(&mut index, &added, &mut superseded, &mut read)?;
        }
        index.damaged.retain(|id| !superseded.contains(id));
        Ok(index)
    }

    fn empty() -> Self {
        Self {
            packs: Vec::new(),
            segments: Vec::new(),
            slots: vec![EMPTY_SLOT; INITIAL_SLOTS],
            len: 0,
            damaged: Vec::new(),
        }
    }

    /// Adds the packs of an index file. A published pack never changes, so one that is already
    /// known with the same length has the same blobs.
    fn add(&mut self, index: &Index, known_packs: &mut HashSet<(ObjectId, u64)>) {
        let is_new = |pack: &&IndexedPack| known_packs.insert((pack.id(), pack.file_len()));
        for pack in index.packs().iter().filter(is_new) {
            let key = self.push_pack(Pack {
                id: pack.id(),
                len: Some(pack.file_len()),
                exists: false,
                retired: false,
                started: false,
            });
            let entries = pack.entries().iter();
            entries.for_each(|entry| self.insert(key, entry));
        }
    }

    /// Index files that could not be read and that no other index supersedes. Blobs that seem
    /// to be missing may be listed there.
    pub fn damaged(&self) -> &[ObjectId] {
        &self.damaged
    }

    /// Takes the ids and lengths of all pack files that exist. From now on, exactly the blobs
    /// in loaded packs that exist with the expected length count as stored, except those in
    /// [retired](Self::retire_packs) packs.
    pub fn confirm_packs(&mut self, existing: impl IntoIterator<Item = (ObjectId, u64)>) {
        let existing: HashMap<_, _> = existing.into_iter().collect();
        // A pack without a length is still being written by this session.
        for pack in self.packs.iter_mut().filter(|pack| pack.len.is_some()) {
            pack.exists = existing.get(&pack.id).copied() == pack.len;
        }
    }

    /// Takes the packs that a tombstone lists. Their blobs can be read, but do not count as
    /// stored, so that new backups do not rely on them.
    pub(crate) fn retire_packs(&mut self, retired: &HashSet<ObjectId>) {
        for pack in &mut self.packs {
            pack.retired |= retired.contains(&pack.id);
        }
    }

    /// Announces a pack that this session writes. Its blobs count as stored at once, because a
    /// session that fails to publish a pack does not commit.
    pub fn start_pack(&mut self, id: ObjectId) -> PackKey {
        self.push_pack(Pack {
            id,
            len: None,
            exists: true,
            retired: false,
            started: true,
        })
    }

    /// Records the final length of a pack.
    pub fn finish_pack(&mut self, pack: PackKey, file_len: u64) {
        self.packs[pack.0 as usize].len = Some(file_len);
    }

    fn push_pack(&mut self, pack: Pack) -> PackKey {
        let key = u32::try_from(self.packs.len()).expect("2^32 packs do not fit into memory");
        self.packs.push(pack);
        PackKey(key)
    }

    /// Adds a blob to a pack. Existing locations of the same blob are kept.
    pub fn insert(&mut self, pack: PackKey, entry: &PackEntry) {
        // At most 7/8 of the slots are used, so searches are short and always end.
        if (self.len + 1) * 8 > self.slots.len() * 7 {
            self.double_slots();
        }
        if self.len.is_multiple_of(SEGMENT_LEN) {
            self.segments.push(Vec::with_capacity(SEGMENT_LEN));
        }
        let segment = self.segments.last_mut().expect("a segment was just added");
        segment.push(Entry {
            entry: *entry,
            pack,
        });
        self.occupy_slot(self.len);
        self.len += 1;
    }

    fn double_slots(&mut self) {
        let slot_count = self.slots.len() * 2;
        // Frees the old table first, which keeps the peak low.
        self.slots = Vec::new();
        self.slots = vec![EMPTY_SLOT; slot_count];
        for position in 0..self.len {
            self.occupy_slot(position);
        }
    }

    fn occupy_slot(&mut self, position: usize) {
        let id = self.entry(position).entry.info.id;
        let mut slot = self.first_slot(&id);
        while self.slots[slot] != EMPTY_SLOT {
            slot = self.next_slot(slot);
        }
        self.slots[slot] = u32::try_from(position)
            .ok()
            .filter(|&position| position != EMPTY_SLOT)
            .expect("2^32 blobs do not fit into memory");
    }

    fn entry(&self, position: usize) -> &Entry {
        &self.segments[position / SEGMENT_LEN][position % SEGMENT_LEN]
    }

    /// Ids are hashes, so any of their bits are evenly distributed.
    fn first_slot(&self, id: &BlobId) -> usize {
        let [a, b, c, d, e, f, g, h, ..] = *id.as_bytes();
        let hash = u64::from_le_bytes([a, b, c, d, e, f, g, h]);
        // The mask makes the truncation on 32-bit systems harmless.
        hash as usize & (self.slots.len() - 1)
    }

    fn next_slot(&self, slot: usize) -> usize {
        (slot + 1) & (self.slots.len() - 1)
    }

    fn entries_of(&self, id: &BlobId) -> impl Iterator<Item = &Entry> {
        self.keys_of(id).map(|key| self.entry(key.0 as usize))
    }

    fn keys_of(&self, id: &BlobId) -> impl Iterator<Item = EntryKey> {
        let id = *id;
        std::iter::successors(Some(self.first_slot(&id)), |&slot| {
            Some(self.next_slot(slot))
        })
        .map(|slot| self.slots[slot])
        .take_while(|&position| position != EMPTY_SLOT)
        .filter(move |&position| self.entry(position as usize).entry.info.id == id)
        .map(EntryKey)
    }

    /// Whether a new backup can use this blob without storing it again.
    pub fn is_stored(&self, id: &BlobId) -> bool {
        self.entries_of(id)
            .any(|entry| self.packs[entry.pack.0 as usize].is_reusable())
    }

    /// Like [`is_stored`](Self::is_stored), but without the packs from
    /// [`start_pack`](Self::start_pack).
    pub fn is_stored_in_loaded_pack(&self, id: &BlobId) -> bool {
        self.reusable_keys(id).next().is_some()
    }

    /// Whether a session stored this blob in a pack from [`start_pack`](Self::start_pack).
    pub(crate) fn is_in_started_pack(&self, id: &BlobId) -> bool {
        self.entries_of(id)
            .any(|entry| self.packs[entry.pack.0 as usize].started)
    }

    /// The copies because of which [`is_stored_in_loaded_pack`](Self::is_stored_in_loaded_pack)
    /// is true.
    pub(crate) fn reusable_copies(&self, id: &BlobId) -> Vec<EntryKey> {
        self.reusable_keys(id).collect()
    }

    fn reusable_keys(&self, id: &BlobId) -> impl Iterator<Item = EntryKey> {
        self.keys_of(id).filter(|key| {
            let pack = &self.packs[self.entry(key.0 as usize).pack.0 as usize];
            pack.is_reusable() && !pack.started
        })
    }

    /// Every known copy of a blob, including those in packs that are missing or have the wrong
    /// length, so that a reader can try them and name the pack.
    pub fn locations(&self, id: &BlobId) -> impl Iterator<Item = BlobLocation> {
        self.entries_of(id).map(|entry| self.locate(entry))
    }

    fn locate(&self, entry: &Entry) -> BlobLocation {
        let pack = &self.packs[entry.pack.0 as usize];
        BlobLocation {
            pack: pack.id,
            pack_len: pack.len,
            is_retired: pack.retired,
            entry: entry.entry,
        }
    }

    /// Every known copy of a blob of this type.
    pub(crate) fn copies(&self, id: &BlobId, blob_type: BlobType) -> Vec<EntryKey> {
        let is_wanted =
            |key: &EntryKey| self.entry(key.0 as usize).entry.info.blob_type == blob_type;
        self.keys_of(id).filter(is_wanted).collect()
    }

    /// The copies of a blob that can be relied on, because their pack exists with the expected
    /// length. Those without a tombstone come first, then those in the pack with the smaller id,
    /// so that the order does not depend on how the storage lists its files.
    pub(crate) fn candidates(&self, id: &BlobId, blob_type: BlobType) -> Vec<EntryKey> {
        let mut candidates = self.copies(id, blob_type);
        candidates.retain(|&key| self.pack_of(key).exists);
        candidates.sort_by_key(|&key| {
            let pack = self.pack_of(key);
            (pack.retired, pack.id, self.location(key).entry.offset)
        });
        candidates
    }

    fn pack_of(&self, key: EntryKey) -> &Pack {
        &self.packs[self.entry(key.0 as usize).pack.0 as usize]
    }

    pub(crate) fn location(&self, key: EntryKey) -> BlobLocation {
        self.locate(self.entry(key.0 as usize))
    }

    /// All copies of all blobs. Those in the same loaded pack follow each other in the order of
    /// their offsets.
    pub(crate) fn keys(&self) -> impl Iterator<Item = EntryKey> + use<> {
        // `occupy_slot` refuses more entries.
        (0..self.len as u32).map(EntryKey)
    }

    /// The ids and expected lengths of all packs. A pack appears twice if two index files
    /// disagree about its length.
    pub(crate) fn packs(&self) -> impl Iterator<Item = (ObjectId, Option<u64>)> {
        self.packs.iter().map(|pack| (pack.id, pack.len))
    }
}

/// Reads index files and adds those that no file read so far supersedes. Returns their ids.
fn add_files<E>(
    index: &mut MemIndex,
    ids: &[ObjectId],
    superseded: &mut HashSet<ObjectId>,
    read: &mut impl FnMut(ObjectId) -> Result<Option<Index>, E>,
) -> Result<Vec<ObjectId>, E> {
    let mut known_packs = HashSet::new();
    let mut added = Vec::new();
    for &id in ids {
        let Some(file) = read(id)? else {
            index.damaged.push(id);
            continue;
        };
        superseded.extend(file.superseded().iter().copied());
        if !superseded.contains(&id) {
            index.add(&file, &mut known_packs);
            added.push(id);
        }
    }
    Ok(added)
}

#[cfg(test)]
mod tests;
