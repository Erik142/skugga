//! Copying what is needed out of packs that are to be deleted.

use std::collections::{BTreeMap, BTreeSet};

use imgtool_format::blob::BlobRecord;
use imgtool_format::header::ObjectId;

use super::copies::Usage;
use super::{Mode, Pruner};
use crate::error::Error;
use crate::mem_index::EntryKey;
use crate::pack_writer::PackWriter;
use crate::removal::WriterLock;
use crate::session::SessionOptions;
use crate::storage::ObjectName;

/// Packs that are emptied together, and the kept copies in them.
#[derive(Default)]
struct Batch {
    packs: Vec<ObjectId>,
    keys: Vec<EntryKey>,
    /// The stored bytes of the kept copies.
    len: u64,
}

impl Pruner<'_> {
    /// Copies the kept copies out of these packs, and then lists the packs in a tombstone. That
    /// is done for one new pack's worth of copies at a time, so that a storage that fills up
    /// keeps what was emptied by then, and later prunes can delete it.
    pub(super) fn repack(
        &mut self,
        writer: &mut WriterLock,
        packs: BTreeSet<ObjectId>,
    ) -> Result<(), Error> {
        for Batch { packs, keys, .. } in self.batches(packs) {
            self.copy(&keys)?;
            self.retire(writer, packs.clone())?;
            self.report.repacked.extend(packs);
        }
        Ok(())
    }

    /// Splits the packs so that the kept copies of each part fill about one new pack. Decided
    /// before anything is copied, because copying adds to the index.
    fn batches(&self, packs: BTreeSet<ObjectId>) -> Vec<Batch> {
        let target = u64::from(self.repository.config().target_pack_size());
        let mut kept = BTreeMap::<_, Vec<_>>::new();
        for key in self.copies.kept_in(&packs) {
            kept.entry(self.copies.index.location(key).pack)
                .or_default()
                .push(key);
        }
        let mut batches = Vec::<Batch>::new();
        for pack in packs {
            let is_full = batches.last().is_none_or(|batch| batch.len >= target);
            batches.extend(is_full.then(Batch::default));
            let of_pack = kept.remove(&pack).unwrap_or_default();
            let batch = batches
                .last_mut()
                .expect("one was just added if there was none");
            batch.len += of_pack.iter().map(|&key| self.stored_len(key)).sum::<u64>();
            batch.packs.push(pack);
            batch.keys.extend(of_pack);
        }
        batches
    }

    fn stored_len(&self, key: EntryKey) -> u64 {
        self.copies.index.location(key).entry.info.stored_len.into()
    }

    /// Finds the packs to be emptied, and reads all kept copies in them. A bad copy is replaced by
    /// one in another pack, which may then have to be emptied as well.
    pub(super) fn check_packs_to_empty(&mut self) -> Result<BTreeSet<ObjectId>, Error> {
        let mut to_empty = self.packs_to_empty();
        let mut unread = self.copies.unread_in(&to_empty);
        while !unread.is_empty() {
            let mut keys = unread.into_iter();
            keys.try_for_each(|key| self.check_kept(key))?;
            to_empty = self.packs_to_empty();
            unread = self.copies.unread_in(&to_empty);
        }
        Ok(to_empty)
    }

    fn check_kept(&mut self, key: EntryKey) -> Result<(), Error> {
        self.cancel.check()?;
        self.copies.is_kept_intact(key).map(drop)
    }

    fn packs_to_empty(&self) -> BTreeSet<ObjectId> {
        let usage = self.copies.usage(&self.packs).into_iter();
        let to_empty = usage.filter(|(pack, usage)| self.is_to_be_emptied(pack, usage));
        to_empty.map(|(pack, _)| pack).collect()
    }

    /// A pack with a blob that has no intact copy is left as it is: its other blobs would be copied
    /// again by each prune.
    fn is_to_be_emptied(&self, pack: &ObjectId, usage: &Usage) -> bool {
        let is_mostly_dead = usage.kept_len < usage.len - usage.kept_len;
        let is_retired = self.tombstones.retired.contains(pack);
        let is_unwanted = is_mostly_dead || is_retired || usage.has_replaced;
        usage.has_kept && !usage.has_lost && is_unwanted
    }

    /// Records are copied as they are stored, in the order in which they are stored. The new
    /// packs and the index that lists them are durable when this returns.
    fn copy(&mut self, keys: &[EntryKey]) -> Result<(), Error> {
        if self.mode == Mode::Dry {
            return Ok(());
        }
        let interval = SessionOptions::default().index_interval;
        let mut writer = PackWriter::new(self.repository, interval).durable();
        let chunk_size = self.repository.config().chunk_size();
        for &key in keys {
            self.cancel.check()?;
            let record = self.copies.checked_record(key)?;
            let name = ObjectName::Pack(self.copies.index.location(key).pack);
            let record = BlobRecord::parse(&record, chunk_size)
                .map_err(|error| Error::format(name, error))?;
            writer.append(&record, &mut self.copies.index)?;
        }
        writer.finish(&mut self.copies.index)
    }
}
