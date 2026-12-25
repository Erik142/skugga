//! Deleting packs that were dead for long enough.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, SystemTime};

use imgtool_format::header::ObjectId;
use imgtool_format::pack::PackEntry;
use imgtool_format::tombstone::Tombstone;

use super::permit::{Facts, Permit};
use super::{Mode, Pruner};
use crate::error::{Error, StorageOp};
use crate::reader::blame_file;
use crate::rebuild::read_pack;
use crate::removal::{NoReaders, WriterLock, remove_packs};
use crate::tombstones::UnusableTombstone;

/// The oldest tombstone counts. One from the future is new.
fn add_ages(
    ages: &mut HashMap<ObjectId, Duration>,
    tombstone: &Tombstone,
    now: SystemTime,
    modified: SystemTime,
) {
    let age = now.duration_since(modified).unwrap_or(Duration::ZERO);
    for pack in tombstone.packs() {
        let oldest = ages.entry(*pack).or_insert(age);
        *oldest = age.max(*oldest);
    }
}

impl Pruner<'_> {
    /// Deletes the packs for which all conditions hold, and what is of no use without them. If
    /// somebody reads from the repository, nothing is done.
    pub(super) fn sweep(&mut self, writer: &mut WriterLock) -> Result<(), Error> {
        let readers = match NoReaders::lock(self.repository) {
            Ok(readers) => readers,
            Err(Error::Locked) => {
                self.report.is_sweep_skipped = true;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        // Another repository may have taken its place since everything was read.
        self.repository.expect_present()?;
        let permits = self.permits(writer)?;
        self.cancel.check()?;
        if self.mode == Mode::Dry {
            self.forget_packs(&permits);
            return Ok(());
        }
        remove_packs(self.repository, (writer, &readers), &permits)?;
        self.forget_packs(&permits);
        self.clean_up((writer, &readers))
    }

    /// Decides which packs to delete.
    fn permits(&mut self, writer: &mut WriterLock) -> Result<Vec<Permit>, Error> {
        let ages = self.ages(writer)?;
        // Reading the kept copies takes long, so that is only done if it can matter.
        let decide = |pack, is_in_use, is_replaced| {
            let age = ages.get(&pack).copied();
            let facts = Facts {
                age,
                is_in_use,
                is_replaced,
            };
            Permit::decide(pack, &facts).ok()
        };
        let in_use = self.copies.packs_in_use();
        let packs = self.packs.keys().copied();
        let due = packs.filter(|pack| decide(*pack, in_use.contains(pack), true).is_some());
        let due: BTreeSet<_> = due.collect();
        let in_doubt = self.check_replacements(&due)?;
        // A copy in one of these packs may have replaced a bad one.
        let in_use = self.copies.packs_in_use();
        let permits = due
            .into_iter()
            .filter_map(|pack| decide(pack, in_use.contains(&pack), !in_doubt.contains(&pack)));
        Ok(permits.collect())
    }

    /// How long ago a tombstone listed each pack, by the clock of the storage. The file of the
    /// writer lock gives the time now, because writing to it needs no space.
    fn ages(&mut self, writer: &mut WriterLock) -> Result<HashMap<ObjectId, Duration>, Error> {
        writer.confirm()?;
        let now = writer.modified()?;
        let mut ages = HashMap::new();
        for (file, tombstone) in &self.tombstones.usable {
            let modified = self.repository.storage().modified(file);
            match modified.map_err(|source| Error::storage(StorageOp::Modified, source)) {
                Ok(modified) => add_ages(&mut ages, tombstone, now, modified),
                Err(error) => self.tombstones.unusable.push(UnusableTombstone {
                    file: *file,
                    error: blame_file(self.repository, error)?,
                }),
            }
        }
        Ok(ages)
    }

    /// Reads the kept copy of each live blob in these packs. Returns the packs that have to stay,
    /// because some blob in them has no intact copy elsewhere or they cannot be read.
    fn check_replacements(
        &mut self,
        due: &BTreeSet<ObjectId>,
    ) -> Result<BTreeSet<ObjectId>, Error> {
        let mut in_doubt = BTreeSet::new();
        for pack in self.unindexed(due) {
            in_doubt.extend(self.doubt_unindexed(pack)?);
        }
        for key in self.copies.index.keys() {
            let copy = self.copies.index.location(key);
            let doubted = match due.contains(&copy.pack) {
                true => self.doubt(copy.pack, &copy.entry)?,
                false => None,
            };
            in_doubt.extend(doubted);
        }
        Ok(in_doubt)
    }

    /// Returns the pack if it must stay because of this blob.
    fn doubt(&mut self, pack: ObjectId, entry: &PackEntry) -> Result<Option<ObjectId>, Error> {
        self.cancel.check()?;
        let is_replaced = self.copies.is_replaced(&entry.info)?;
        Ok((!is_replaced).then_some(pack))
    }

    /// The packs that no index lists with the length that they have.
    fn unindexed(&self, packs: &BTreeSet<ObjectId>) -> BTreeSet<ObjectId> {
        let listed = self.copies.index.packs();
        let listed = listed.filter(|(pack, len)| self.packs.get(pack).copied() == *len);
        let listed: HashSet<_> = listed.map(|(pack, _)| pack).collect();
        packs
            .iter()
            .copied()
            .filter(|pack| !listed.contains(pack))
            .collect()
    }

    /// Like [`doubt`](Self::doubt) for a pack whose directory says what is in it. Without one,
    /// nothing in it could ever be used. That is not known if it cannot be read.
    fn doubt_unindexed(&mut self, pack: ObjectId) -> Result<Option<ObjectId>, Error> {
        let content = read_pack(self.repository, pack);
        let content = match content.map_err(|error| blame_file(self.repository, error)) {
            Ok(content) => content,
            Err(Ok(Error::Corrupt { .. })) => return Ok(None),
            Err(error) => {
                self.copies.damage.entry(pack).or_insert(error?);
                return Ok(Some(pack));
            }
        };
        let mut doubted = None;
        for entry in content.entries() {
            doubted = doubted.or(self.doubt(pack, entry)?);
        }
        Ok(doubted)
    }

    /// Records that packs are gone.
    fn forget_packs(&mut self, deleted: &[Permit]) {
        for pack in deleted.iter().map(Permit::pack) {
            self.report.bytes_freed += self.packs.remove(&pack).unwrap_or(0);
            self.report.deleted.push(pack);
        }
        let packs = self.packs.iter().map(|(&id, &len)| (id, len));
        self.copies.index.confirm_packs(packs);
    }
}
