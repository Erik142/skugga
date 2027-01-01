//! Naming the backups that are incomplete because of what was found.

use std::collections::{BTreeSet, HashMap};

use skugga_format::blob::{BlobId, BlobType};
use skugga_format::header::ObjectId;
use skugga_format::region_map::RegionMap;

use crate::check::{MapLayout, WRONG_CHUNK_LEN};

use super::{EntryKey, Error, MapUse, ObjectName, Region, Verifier, WalkedMaps};

/// The findings because of which a map or its chunks cannot be read. Maps that can are not in it.
type Unreadable = HashMap<MapLayout, Vec<usize>>;

impl Verifier<'_> {
    /// Walks all maps again. This must be the last step, because it needs to know all bad copies.
    pub(super) fn name_affected(&mut self, backups: &[ObjectId]) -> Result<(), Error> {
        self.walked = WalkedMaps::default();
        let mut unreadable = Unreadable::new();
        for backup in backups {
            self.name_causes(*backup, &mut unreadable)?;
        }
        Ok(())
    }

    /// Adds a backup to the findings because of which it is incomplete.
    fn name_causes(&mut self, backup: ObjectId, unreadable: &mut Unreadable) -> Result<(), Error> {
        let Some(manifest) = self.read_manifest(&backup)? else {
            return Ok(());
        };
        let mut causes = BTreeSet::new();
        for region in Region::all_of(&manifest, self.repository.config().chunk_size()) {
            self.cancel.check()?;
            causes.extend(self.causes(&region, unreadable)?);
        }
        for cause in causes {
            self.findings.affect(cause, backup);
        }
        Ok(())
    }

    fn causes(
        &mut self,
        region: &Region<'_>,
        unreadable: &mut Unreadable,
    ) -> Result<Vec<usize>, Error> {
        let copies = self.index.copies(region.map_id, BlobType::Map);
        let Some(&first) = copies.first() else {
            return Ok(self.findings.add_unlisted(region.map_id));
        };
        let map_use = MapUse::new(first, region);
        let known = |unreadable: &Unreadable| unreadable.get(&map_use.layout).cloned();
        if !self.walked.insert(map_use) {
            return Ok(known(unreadable).unwrap_or_default());
        }
        let last = self.walked.take_last(&map_use);
        let map = match last {
            Some(map) => Some(region.check_omitted(&map).map(|()| map)),
            None => self.read_map(&copies)?.map(|raw| region.parse_map(&raw)),
        };
        let causes = match map {
            None => self.packs_of(&copies),
            Some(Ok(map)) => {
                let causes = self.causes_in_map(region, &map);
                self.walked.keep(&map_use, map);
                causes
            }
            Some(Err(error)) => {
                // The next backup that refers to this map here is damaged itself.
                self.walked.remove(&map_use);
                let manifest = ObjectName::Manifest(region.backup());
                return Ok(vec![self.findings.add_file(manifest, error)]);
            }
        };
        if !causes.is_empty() {
            unreadable.insert(map_use.layout, causes.clone());
        }
        Ok(causes)
    }

    fn causes_in_map(&mut self, region: &Region<'_>, map: &RegionMap) -> Vec<usize> {
        let chunks = region.data(map);
        let causes = chunks.flat_map(|(id, len)| self.causes_of_chunk(id, len));
        // Without repetitions.
        causes.collect::<BTreeSet<_>>().into_iter().collect()
    }

    fn causes_of_chunk(&mut self, id: &BlobId, len: u64) -> Vec<usize> {
        let copies = self.index.copies(id, BlobType::Data);
        if copies.is_empty() {
            return self.findings.add_unlisted(id);
        }
        if copies.iter().any(|&copy| self.is_usable(copy, len)) {
            return Vec::new();
        }
        for &copy in copies.iter().filter(|&&copy| !self.bad.contains(copy)) {
            let object = ObjectName::Pack(self.index.location(copy).pack);
            let detail = WRONG_CHUNK_LEN;
            self.findings
                .add_file(object, Error::Corrupt { object, detail });
        }
        self.packs_of(&copies)
    }

    /// The findings for the packs of these copies, none of which can be used.
    fn packs_of(&self, copies: &[EntryKey]) -> Vec<usize> {
        let packs = copies.iter().map(|&copy| self.index.location(copy).pack);
        packs
            .filter_map(|pack| self.findings.file(ObjectName::Pack(pack)))
            .collect()
    }
}
