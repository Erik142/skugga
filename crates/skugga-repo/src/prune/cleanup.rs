//! Taking deleted packs out of the index, and deleting files that nothing needs any more.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::ErrorKind;

use skugga_format::header::ObjectId;
use skugga_format::index::Index;

use super::Pruner;
use crate::error::{Error, MissingObject, StorageOp};
use crate::reader::{blame_file, read_index};
use crate::rebuild::IndexWriter;
use crate::removal::{NoReaders, WriterLock, remove_indexes, remove_used_up_tombstones};
use crate::repository::Repository;
use crate::storage::ObjectName;

/// What a readable index file says.
#[derive(Debug)]
struct Listed {
    superseded: Vec<ObjectId>,
    /// The packs and their lengths.
    packs: Vec<(ObjectId, u64)>,
}

/// All index files, also those that are not in force.
#[derive(Debug, Default)]
pub(super) struct IndexFiles {
    pub(super) ids: Vec<ObjectId>,
    readable: BTreeMap<ObjectId, Listed>,
}

/// How to get rid of index files.
struct Replacement {
    /// Those in force that list a pack which is gone.
    stale: Vec<ObjectId>,
    /// Those that another one supersedes.
    superseded: Vec<ObjectId>,
    /// Whether some superseded one could come into force again without a new index.
    is_needed: bool,
}

impl IndexFiles {
    pub(super) fn add(&mut self, id: ObjectId, index: &Index) {
        let packs = index.packs().iter();
        let listed = Listed {
            superseded: index.superseded().to_vec(),
            packs: packs.map(|pack| (pack.id(), pack.file_len())).collect(),
        };
        self.readable.insert(id, listed);
    }

    /// `packs` are those that exist.
    fn replacement(&self, packs: &BTreeMap<ObjectId, u64>) -> Replacement {
        let names = |listed: &Listed| listed.superseded.clone();
        let all_superseded: HashSet<_> = self.readable.values().flat_map(names).collect();
        let is_stale = |it: &Listed| it.packs.iter().any(|(pack, _)| !packs.contains_key(pack));
        let in_force = self.readable.iter();
        let in_force = in_force.filter(|(id, _)| !all_superseded.contains(id));
        let (stale, staying): (Vec<_>, Vec<_>) = in_force.partition(|(_, it)| is_stale(it));

        // One that only a superseded index names would be in force once that is deleted.
        let named = staying.into_iter().flat_map(|(_, it)| names(it));
        let named: HashSet<_> = named.collect();
        let mut superseded = self.ids.clone();
        superseded.retain(|id| all_superseded.contains(id));
        Replacement {
            is_needed: !stale.is_empty() || superseded.iter().any(|id| !named.contains(id)),
            stale: stale.into_iter().map(|(&id, _)| id).collect(),
            superseded,
        }
    }

    /// Which packs to take from which of these files, so that each that exists is listed once.
    /// If files disagree about a length, the one that the pack has counts.
    fn choose(
        &self,
        files: &[ObjectId],
        existing: &BTreeMap<ObjectId, u64>,
    ) -> BTreeMap<ObjectId, ObjectId> {
        let listed = files
            .iter()
            .filter_map(|id| Some((id, self.readable.get(id)?)));
        let listed = listed.flat_map(|(id, it)| it.packs.iter().map(|pack| (*id, *pack)));
        let is_right = |&(_, (pack, len)): &(_, (ObjectId, u64))| existing.get(&pack) == Some(&len);
        let (right, wrong): (Vec<_>, Vec<_>) = listed.partition(is_right);
        // The last one stays.
        let sorted = wrong.into_iter().chain(right);
        let mut chosen: BTreeMap<_, _> = sorted.map(|(file, (pack, _))| (pack, file)).collect();
        chosen.retain(|pack, _| existing.contains_key(pack));
        chosen
    }
}

impl Pruner<'_> {
    /// Publishes an index without the packs that are gone, and deletes the index files that it
    /// supersedes, then the tombstones of which all packs are gone.
    pub(super) fn clean_up(
        &mut self,
        (writer, readers): (&mut WriterLock, &NoReaders),
    ) -> Result<(), Error> {
        let present = self.present_packs()?;
        let Replacement {
            stale,
            mut superseded,
            is_needed,
        } = self.index_files.replacement(&present);
        superseded.extend(&stale);
        if is_needed {
            self.replace_indexes(writer, (&stale, superseded.clone()), &present)?;
        }
        let (removed, result) = remove_indexes(self.repository, (writer, readers), &superseded);
        self.report.undeleted.extend(removed.undeleted);
        result?;

        self.remove_used_up((writer, readers), &present)
    }

    /// The packs of the listing, and those that an index file or a tombstone names and that are
    /// there although the listing left them out, as behind a linked directory.
    fn present_packs(&self) -> Result<BTreeMap<ObjectId, u64>, Error> {
        let indexed = self.index_files.readable.values();
        let indexed = indexed.flat_map(|it| it.packs.iter().map(|(pack, _)| *pack));
        let retired = self.tombstones.usable.iter();
        let retired = retired.flat_map(|(_, it)| it.packs().iter().copied());
        let named: BTreeSet<_> = indexed.chain(retired).collect();
        let unlisted = named.into_iter();
        let unlisted = unlisted.filter(|pack| !self.packs.contains_key(pack));
        let found = unlisted
            .filter_map(|pack| Some(self.unlisted_len(pack).transpose()?.map(|l| (pack, l))));
        let found: Vec<_> = found.collect::<Result<_, _>>()?;
        let mut present = self.packs.clone();
        present.extend(found);
        Ok(present)
    }

    /// The length of a pack that the listing left out, or `None` if it is gone. One of which
    /// this cannot be told counts as there, with length 0.
    fn unlisted_len(&self, pack: ObjectId) -> Result<Option<u64>, Error> {
        let name = ObjectName::Pack(pack);
        let error = match self.repository.storage().len(&name) {
            Ok(len) => return Ok(Some(len)),
            Err(error) if error.kind() == ErrorKind::NotFound => Error::Missing {
                object: MissingObject::File(name),
            },
            Err(source) => Error::storage(StorageOp::Len, source),
        };
        // On a share that disappeared, nothing is found either.
        match blame_file(self.repository, error)? {
            Error::Missing { .. } => Ok(None),
            _ => Ok(Some(0)),
        }
    }

    /// Deletes the tombstones of which all packs are gone.
    fn remove_used_up(
        &mut self,
        locks: (&mut WriterLock, &NoReaders),
        present: &BTreeMap<ObjectId, u64>,
    ) -> Result<(), Error> {
        let unusable = &self.tombstones.unusable;
        let unusable: BTreeSet<_> = unusable.iter().map(|it| it.file).collect();
        let is_gone = |pack: &ObjectId| !present.contains_key(pack);
        let usable = self.tombstones.usable.iter();
        let used_up = usable.filter(|(_, it)| it.packs().iter().all(is_gone));
        let mut used_up: Vec<_> = used_up.map(|(file, _)| *file).collect();
        used_up.retain(|file| !unusable.contains(file));
        let (removed, result) = remove_used_up_tombstones(self.repository, locks, &used_up);
        self.report.undeleted.extend(removed.undeleted);
        result
    }

    /// Lists the packs of the stale files that still exist again.
    fn replace_indexes(
        &self,
        writer: &mut WriterLock,
        (stale, superseded): (&[ObjectId], Vec<ObjectId>),
        present: &BTreeMap<ObjectId, u64>,
    ) -> Result<(), Error> {
        let chosen = self.index_files.choose(stale, present);
        let mut indexes = IndexWriter::new(self.repository, superseded);
        writer.confirm()?;
        for id in stale {
            self.cancel.check()?;
            // Only one file is in memory at a time.
            let index = read_again(self.repository, *id)?;
            let packs = index.packs().iter();
            let packs = packs.filter(|pack| chosen.get(&pack.id()) == Some(id));
            packs.cloned().try_for_each(|pack| indexes.add(pack))?;
        }
        writer.confirm()?;
        indexes.finish()
    }
}

/// The file was readable before, so an error stops everything.
fn read_again(repository: &Repository, id: ObjectId) -> Result<Index, Error> {
    read_index(repository, id)?
}
