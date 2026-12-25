//! Copying what is needed out of packs that are to be deleted.

use std::collections::BTreeSet;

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

impl Pruner<'_> {
    /// Copies the kept copies out of these packs, and then lists the packs in a tombstone.
    pub(super) fn repack(
        &mut self,
        writer: &mut WriterLock,
        packs: BTreeSet<ObjectId>,
    ) -> Result<(), Error> {
        if self.mode == Mode::Real {
            self.copy_kept(&packs)?;
        }
        self.retire(writer, packs.iter().copied().collect())?;
        self.report.repacked.extend(packs);
        Ok(())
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

    /// Records are copied as they are stored, in the order in which they are stored.
    fn copy_kept(&mut self, packs: &BTreeSet<ObjectId>) -> Result<(), Error> {
        let interval = SessionOptions::default().index_interval;
        let mut writer = PackWriter::new(self.repository, interval).durable();
        let chunk_size = self.repository.config().chunk_size();
        for key in self.copies.kept_in(packs) {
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
