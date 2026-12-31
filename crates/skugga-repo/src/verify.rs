//! Reading a repository back and naming everything that is damaged.
//!
//! The maps are walked once to find the referenced copies, which are then read pack by
//! pack, ahead of the check.
//! Only if something is damaged, the maps are walked again to name the affected backups. A list
//! of backups for each blob would need too much memory.

mod affected;
mod content;
mod findings;
mod retire;

use std::collections::HashSet;
use std::sync::Arc;

use skugga_format::blob::{BlobId, BlobType};
use skugga_format::header::ObjectId;
use skugga_format::manifest::{Manifest, StreamContent};
use skugga_format::region_map::RegionMap;

use crate::cancel::CancelToken;
use crate::check::Region;
use crate::error::Error;
use crate::mem_index::{EntryKey, EntrySet, MemIndex};
use crate::reader::{BlobReader, DamagedIndex, blame_file, check_still_there, expect_pack};
use crate::repository::{Repository, files};
use crate::storage::{ObjectKind, ObjectName};
use crate::tombstones::{TombstoneFile, read_tombstones};

use findings::Findings;
pub use findings::{DamagedObject, Finding};
pub use retire::RetireReport;

/// What to verify. The default is everything.
#[derive(Debug, Clone, Default)]
pub struct VerifyOptions {
    /// The backups whose content is checked; all if empty. The manifests of the others are
    /// checked nevertheless, as are all index files, tombstones and pack lengths.
    pub backups: Vec<ObjectId>,
    /// Leaves out reading data blobs, so that damage to them goes unnoticed.
    pub quick: bool,
}

/// What a verification found.
#[derive(Debug)]
pub struct VerifyReport {
    /// Everything that is damaged, missing or cannot be read, sorted by object.
    pub findings: Vec<Finding>,
    /// Backups that were checked, not counting those of which only the manifest was.
    pub backups: u64,
    /// Copies of blobs that were read.
    pub blobs_read: u64,
    /// The size of these copies as stored.
    pub bytes_read: u64,
}

impl Repository {
    /// Reads every copy of every blob that the backups refer to, and checks all manifests, index
    /// files, tombstones and pack lengths.
    ///
    /// Damage does not end this, but is reported with the backups that it affects. An error means
    /// that the check could not be completed, for example because the storage disappeared or an
    /// index file of a newer version was found ([`Error::Unsupported`]). An unknown id in the
    /// options is refused with [`Error::InvalidArgument`].
    ///
    /// Damaged index files that another one supersedes are not reported, and neither are packs
    /// that no index lists.
    ///
    /// Holds the shared readers lock and writes nothing. Backups may run at the same time; those
    /// that finish later are not covered.
    pub fn verify(
        &self,
        options: &VerifyOptions,
        cancel: &CancelToken,
    ) -> Result<VerifyReport, Error> {
        let _lock = self.lock_for_reading()?;
        let extent = if options.quick {
            Extent::Maps
        } else {
            Extent::Referenced
        };
        let verifier = self.check(&options.backups, extent, cancel)?;
        Ok(verifier.into_report())
    }

    /// Finds everything that is damaged. The caller holds the readers lock.
    fn check<'a>(
        &'a self,
        wanted: &[ObjectId],
        extent: Extent,
        cancel: &'a CancelToken,
    ) -> Result<Verifier<'a>, Error> {
        // A backup publishes packs, then their index, then the manifest. In the opposite order,
        // everything that a listed manifest needs is found.
        let mut backups = list_ids(self, ObjectKind::Manifest)?;
        backups.sort_unstable();
        let linked = self.linked_manifest_ids()?;
        let blobs = load_blobs(self)?;
        let packs = files::list_files(self.storage(), ObjectKind::Pack)?;
        let tombstones = read_tombstones(self)?;
        // An empty directory in place of the repository would have no damage.
        self.expect_present()?;
        let (chosen, others) = choose(backups, &linked, wanted)?;

        let mut verifier = Verifier::new(self, blobs, cancel);
        verifier.check_tombstones(tombstones);
        verifier.report_linked(&linked);
        verifier.check_packs(&packs.into_iter().collect())?;
        verifier.check_directories()?;
        for backup in &others {
            verifier.read_manifest(backup)?;
        }
        for backup in &chosen {
            verifier.mark_backup(backup)?;
        }
        verifier.read_blobs(extent)?;
        if verifier.is_affected {
            verifier.name_affected(&chosen)?;
        }
        verifier.backups = chosen.len() as u64;
        Ok(verifier)
    }
}

/// Which copies of blobs are read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Extent {
    /// Those of the maps that the backups refer to.
    Maps,
    /// All that the backups refer to.
    Referenced,
    /// All that an index lists.
    EveryCopy,
}

/// Splits the backups into those that were asked for and the others.
fn choose(
    backups: Vec<ObjectId>,
    linked: &[ObjectId],
    wanted: &[ObjectId],
) -> Result<(Vec<ObjectId>, Vec<ObjectId>), Error> {
    let is_unknown = |id: &ObjectId| !backups.contains(id) && !linked.contains(id);
    if wanted.iter().any(is_unknown) {
        let detail = "no backup has this id";
        return Err(Error::InvalidArgument { detail });
    }
    let is_chosen = |id: &ObjectId| wanted.is_empty() || wanted.contains(id);
    Ok(backups.into_iter().partition(is_chosen))
}

/// The index, with the index files that are links or directories among the damaged ones, because
/// what only they list is unknown.
fn load_blobs(repository: &Repository) -> Result<BlobReader<'_>, Error> {
    let load = BlobReader::load(repository);
    let mut blobs = load.map_err(|error| check_still_there(repository, error))?;
    let linked = files::list_irregular(repository.storage(), ObjectKind::Index)?;
    blobs
        .damaged
        .extend(linked.into_iter().map(|file| DamagedIndex {
            file,
            error: files::not_regular(),
        }));
    Ok(blobs)
}

fn list_ids(repository: &Repository, kind: ObjectKind) -> Result<Vec<ObjectId>, Error> {
    let files = files::list_files(repository.storage(), kind)?;
    Ok(files.into_iter().map(|(id, _)| id).collect())
}

struct Verifier<'a> {
    repository: &'a Repository,
    cancel: &'a CancelToken,
    /// Shared with the thread that reads ahead.
    index: Arc<MemIndex>,
    /// Copies that a backup refers to.
    referenced: EntrySet,
    /// Copies that were found to be unusable.
    bad: EntrySet,
    /// Packs of which the header, directory or footer is damaged or cannot be read.
    bad_metadata: Vec<ObjectId>,
    /// Maps that were walked.
    walked: HashSet<MapUse>,
    /// Whether some backup may be incomplete.
    is_affected: bool,
    findings: Findings,
    /// Backups whose content was checked.
    backups: u64,
    blobs_read: u64,
    bytes_read: u64,
}

/// A map, named by its first copy, and what it must describe. Backups share maps, and one that
/// fits one region need not fit another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct MapUse {
    map: EntryKey,
    len: u64,
    allocation_unit: u32,
    all_used: bool,
}

impl MapUse {
    fn new(map: EntryKey, region: &Region<'_>) -> Self {
        Self {
            map,
            len: region.len(),
            allocation_unit: region.stream.allocation_unit.bytes(),
            all_used: region.stream.content == StreamContent::AllSectors,
        }
    }
}

impl<'a> Verifier<'a> {
    fn new(repository: &'a Repository, blobs: BlobReader<'a>, cancel: &'a CancelToken) -> Self {
        let BlobReader { index, damaged, .. } = blobs;
        let index = Arc::new(index);
        Self {
            repository,
            cancel,
            referenced: EntrySet::new(&index),
            bad: EntrySet::new(&index),
            index,
            bad_metadata: Vec::new(),
            walked: HashSet::new(),
            is_affected: false,
            findings: Findings::new(damaged),
            backups: 0,
            blobs_read: 0,
            bytes_read: 0,
        }
    }

    fn check_tombstones(&mut self, tombstones: Vec<TombstoneFile>) {
        for (file, tombstone) in tombstones {
            let error = tombstone.err();
            error.map(|error| self.findings.add_file(file, error));
        }
    }

    /// Reports manifests that are links or directories. Their backups cannot be checked.
    fn report_linked(&mut self, backups: &[ObjectId]) {
        for &backup in backups {
            let file = ObjectName::Manifest(backup);
            let finding = self.findings.add_file(file, files::not_regular());
            self.findings.affect(finding, backup);
        }
    }

    /// Marks everything that a backup refers to, and reads its maps.
    fn mark_backup(&mut self, backup: &ObjectId) -> Result<(), Error> {
        let Some(manifest) = self.read_manifest(backup)? else {
            return Ok(());
        };
        for region in Region::all_of(&manifest, self.repository.config().chunk_size()) {
            self.cancel.check()?;
            self.mark_region(&region)?;
        }
        Ok(())
    }

    fn mark_region(&mut self, region: &Region<'_>) -> Result<(), Error> {
        let Some(map) = self.map_to_mark(region)? else {
            return Ok(());
        };
        for (id, len) in region.data(&map) {
            self.mark_chunk(id, len);
        }
        Ok(())
    }

    fn mark_chunk(&mut self, id: &BlobId, len: u64) {
        let copies = self.index.copies(id, BlobType::Data);
        self.is_affected |= !copies.iter().any(|&copy| self.is_usable(copy, len));
        for copy in copies {
            self.referenced.insert(copy);
        }
    }

    /// Reports a manifest that cannot be used, and returns `None` for it.
    fn read_manifest(&mut self, backup: &ObjectId) -> Result<Option<Manifest>, Error> {
        self.cancel.check()?;
        match self.repository.manifest(backup) {
            Ok(manifest) => Ok(Some(manifest)),
            Err(error) => {
                let error = blame_file(self.repository, error)?;
                let finding = self.findings.add_file(ObjectName::Manifest(*backup), error);
                self.findings.affect(finding, *backup);
                Ok(None)
            }
        }
    }

    /// The map of a region, unless it was walked before or cannot be used.
    fn map_to_mark(&mut self, region: &Region<'_>) -> Result<Option<RegionMap>, Error> {
        let copies = self.index.copies(region.map_id, BlobType::Map);
        if let Some(&map) = copies.first()
            && !self.walked.insert(MapUse::new(map, region))
        {
            return Ok(None);
        }
        let raw = self.read_map(&copies)?;
        let map = raw.and_then(|raw| region.parse_map(&raw).ok());
        self.is_affected |= map.is_none();
        Ok(map)
    }

    /// Whether a copy of a data blob can be the content of a chunk of this length.
    fn is_usable(&self, copy: EntryKey, len: u64) -> bool {
        !self.bad.contains(copy) && u64::from(self.index.location(copy).entry.info.raw_len) == len
    }

    fn into_report(self) -> VerifyReport {
        VerifyReport {
            findings: self.findings.into_sorted(),
            backups: self.backups,
            blobs_read: self.blobs_read,
            bytes_read: self.bytes_read,
        }
    }
}
