//! Naming the backups that need a blob of which every copy is bad.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use imgtool_format::blob::BlobType;
use imgtool_format::header::ObjectId;

use super::Pruner;
use crate::check::Region;
use crate::error::Error;
use crate::mem_index::EntryKey;
use crate::reader::missing_blob;

/// The packs with bad copies of what a map refers to, for each map that was walked.
type BadPacks = HashMap<EntryKey, BTreeSet<ObjectId>>;

impl Pruner<'_> {
    /// The backups that are incomplete because of each pack, in ascending order. The maps are
    /// walked again for that, which is rarely necessary, because a list of backups for each blob
    /// would need too much memory.
    pub(super) fn affected_backups(&mut self) -> Result<BTreeMap<ObjectId, Vec<ObjectId>>, Error> {
        let mut affected = BTreeMap::<_, Vec<_>>::new();
        if !self.copies.has_lost() {
            return Ok(affected);
        }
        let mut walked = BadPacks::new();
        for backup in self.backups.clone() {
            let packs = self.bad_packs_of(&backup, &mut walked)?.into_iter();
            packs.for_each(|pack| affected.entry(pack).or_default().push(backup));
        }
        Ok(affected)
    }

    fn bad_packs_of(
        &mut self,
        backup: &ObjectId,
        walked: &mut BadPacks,
    ) -> Result<BTreeSet<ObjectId>, Error> {
        let manifest = self.repository.manifest(backup)?;
        let mut packs = BTreeSet::new();
        for region in Region::all_of(&manifest, self.repository.config().chunk_size()) {
            self.cancel.check()?;
            packs.extend(self.bad_packs_in(&region, walked)?);
        }
        Ok(packs)
    }

    fn bad_packs_in(
        &mut self,
        region: &Region<'_>,
        walked: &mut BadPacks,
    ) -> Result<BTreeSet<ObjectId>, Error> {
        // Everything was found before, so an error here means that the storage fails.
        let not_there = || missing_blob(region.map_id);
        let map = self.copies.keep(region.map_id, BlobType::Map, None);
        let map = map.ok_or_else(not_there)?;
        if let Some(packs) = walked.get(&map) {
            return Ok(packs.clone());
        }
        let raw = self.copies.read_kept(map)?.ok_or_else(not_there)?;
        let map_content = region.parse_map(&raw)?;
        let chunks = region.data(&map_content);
        let packs = chunks.flat_map(|(id, _)| self.copies.packs_of_lost(id, BlobType::Data));
        let packs: BTreeSet<_> = packs.collect();
        walked.insert(map, packs.clone());
        Ok(packs)
    }
}
