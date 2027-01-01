//! Reclaiming the space of what no backup needs.
//!
//! Packs are not deleted at once, but listed in a tombstone, so that a writer which lost its lock
//! without noticing cannot commit a backup that relies on a pack which is gone.

mod affected;
mod cleanup;
mod copies;
mod mark;
mod permit;
mod repack;
mod sweep;

use std::collections::BTreeMap;

use skugga_format::header::ObjectId;

use crate::cancel::CancelToken;
use crate::check::WalkedMaps;
use crate::error::{Error, Interrupted, StorageOp};
pub use crate::removal::Undeleted;
use crate::removal::WriterLock;
use crate::repository::{Repository, files};
use crate::storage::ObjectKind;
use crate::tombstones::{Tombstones, UnusableTombstone, publish_tombstones};

use cleanup::IndexFiles;
use copies::Copies;
use mark::{Marker, expect_regular_manifests, load_index};
pub(crate) use permit::Permit;

/// What [`Repository::prune`] did.
#[derive(Debug, Default)]
pub struct PruneReport {
    /// If false, nothing was done, because everything would have counted as not needed.
    pub has_backups: bool,
    /// Packs that were listed in a new tombstone, in ascending order.
    pub retired: Vec<ObjectId>,
    /// If true, nothing was deleted, because somebody was reading from the repository.
    pub is_sweep_skipped: bool,
    /// Packs whose needed blobs were copied to new packs, in ascending order. The next calls delete
    /// them like others that are not needed.
    pub repacked: Vec<ObjectId>,
    /// Packs that were deleted, in ascending order.
    pub deleted: Vec<ObjectId>,
    /// The size of the deleted packs.
    pub bytes_freed: u64,
    /// The size of the packs that a usable tombstone lists and a later call can delete. One without
    /// which a backup is incomplete does not count.
    pub bytes_waiting: u64,
    /// Files that should have been deleted, but could not be. All others were, and what followed was
    /// done as well. The next call tries these again.
    pub undeleted: Vec<Undeleted>,
    /// Packs that have a bad blob or cannot be read, in ascending order. One without which a backup
    /// is incomplete was not deleted.
    pub damaged: Vec<DamagedPack>,
    /// Tombstones that could not be used. They stay, and nothing that only they list is deleted.
    pub unusable_tombstones: Vec<UnusableTombstone>,
    /// Set if a run could not finish and could not tell which backups are incomplete, so that
    /// those of the damaged packs are unknown.
    pub is_affected_unknown: bool,
}

impl PruneReport {
    fn has_something_to_tell(&self) -> bool {
        !(self.deleted.is_empty()
            && self.retired.is_empty()
            && self.repacked.is_empty()
            && self.damaged.is_empty()
            && self.undeleted.is_empty()
            && self.unusable_tombstones.is_empty())
    }
}

/// A pack in which something is damaged. Only what had to be read was checked.
#[derive(Debug)]
pub struct DamagedPack {
    pub pack: ObjectId,
    /// The first problem found.
    pub error: Error,
    /// The backups that are incomplete because of it, in ascending order. Empty if there is an
    /// intact copy of everything that is needed.
    pub backups: Vec<ObjectId>,
}

impl Repository {
    /// Deletes packs that no backup needs, if a tombstone has listed them for 72 hours. Lists
    /// others that no backup needs in a tombstone, so that a later call can delete them. If a
    /// pack has a tombstone or a damaged blob, or less than half of it is needed, what is needed is
    /// copied to a new pack first.
    ///
    /// Everything that the backups need must be there. Otherwise this fails with
    /// [`Error::PruneStopped`] and changes nothing. The content of chunks is not read for that.
    /// A repository without backups is left as it is. One with a manifest, index file or tombstone
    /// of a higher major or minor version than this program writes is refused with
    /// [`Error::Unsupported`].
    ///
    /// Holds the writer lock, so it fails like [`start_session`](Self::start_session).
    pub fn prune(&self, cancel: &CancelToken) -> Result<PruneReport, Error> {
        self.prune_reporting(cancel).map_err(|it| it.error)
    }

    /// Like [`prune`](Self::prune), but a failure comes with what was found and deleted before it.
    pub fn prune_reporting(
        &self,
        cancel: &CancelToken,
    ) -> Result<PruneReport, Interrupted<PruneReport>> {
        self.prune_as(Mode::Real, cancel)
    }

    /// Reports what [`prune`](Self::prune) would do now, without changing any file but those of the
    /// locks. Takes the same locks, reads the same blobs and fails for the same reasons, except
    /// those that only writing has, such as a full storage.
    pub fn prune_dry_run(&self, cancel: &CancelToken) -> Result<PruneReport, Error> {
        self.prune_as(Mode::Dry, cancel).map_err(|it| it.error)
    }

    fn prune_as(
        &self,
        mode: Mode,
        cancel: &CancelToken,
    ) -> Result<PruneReport, Interrupted<PruneReport>> {
        let mut writer = WriterLock::take(self)?;
        let backups = self.manifest_ids()?;
        expect_regular_manifests(self)?;
        if backups.is_empty() {
            return Ok(PruneReport::default());
        }
        if mode == Mode::Real {
            self.storage()
                .clear_tmp()
                .map_err(|source| Error::storage(StorageOp::Remove, source))?;
        }
        let mut pruner = Pruner::mark(self, backups, (mode, cancel))?;
        let outcome = pruner.run(&mut writer);
        pruner.finish(outcome)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Real,
    /// Makes all decisions, but leaves out what changes files.
    Dry,
}

/// What is known about the repository. It stays true because of the writer lock.
struct Pruner<'r> {
    repository: &'r Repository,
    mode: Mode,
    cancel: &'r CancelToken,
    /// In ascending order.
    backups: Vec<ObjectId>,
    index_files: IndexFiles,
    copies: Copies<'r>,
    /// All pack files that exist, and their lengths.
    packs: BTreeMap<ObjectId, u64>,
    tombstones: Tombstones,
    report: PruneReport,
}

impl<'r> Pruner<'r> {
    /// Reads everything but the chunks. Changes nothing.
    fn mark(
        repository: &'r Repository,
        mut backups: Vec<ObjectId>,
        (mode, cancel): (Mode, &'r CancelToken),
    ) -> Result<Self, Error> {
        backups.sort_unstable();
        let (mut index, index_files) = load_index(repository)?;
        let packs = files::list_files(repository.storage(), ObjectKind::Pack)?;
        let packs: BTreeMap<_, _> = packs.into_iter().collect();
        let tombstones = Tombstones::read(repository)?;
        tombstones.expect_known_versions()?;
        // An empty directory in place of the repository would have no tombstones.
        repository.expect_present()?;
        index.confirm_packs(packs.iter().map(|(&id, &len)| (id, len)));
        index.retire_packs(&tombstones.retired);
        let mut copies = Copies::new(repository, index);
        let mut marker = Marker {
            repository,
            cancel,
            copies: &mut copies,
            walked: WalkedMaps::default(),
        };
        backups.iter().try_for_each(|&id| marker.mark(id))?;
        Ok(Self {
            repository,
            mode,
            cancel,
            backups,
            index_files,
            copies,
            packs,
            tombstones,
            report: PruneReport {
                has_backups: true,
                ..PruneReport::default()
            },
        })
    }

    /// Everything after the mark.
    fn run(&mut self, writer: &mut WriterLock) -> Result<(), Error> {
        self.make_durable()?;
        self.sweep(writer)?;
        let to_empty = self.check_packs_to_empty()?;
        self.retire_useless_packs(writer)?;
        self.repack(writer, to_empty)
    }

    /// Makes durable what others have done: a crash must neither bring back a backup after what
    /// it needs is gone, nor undo a file because of which others are deleted.
    fn make_durable(&self) -> Result<(), Error> {
        if self.mode == Mode::Dry {
            return Ok(());
        }
        files::sync_backups(
            self.repository.storage(),
            self.backups.iter().copied(),
            self.index_files.ids.iter().copied(),
            self.packs.keys().copied(),
        )
    }

    /// Lists dead packs in a tombstone, also those that no index lists, and packs with a bad copy.
    /// Later prunes and backups could rely on the bad one, and after an interruption nobody would
    /// know about it. If there is no intact copy, the next backup of a source that still has the
    /// data stores it again.
    fn retire_useless_packs(&mut self, writer: &mut WriterLock) -> Result<(), Error> {
        let usage = self.copies.usage(&self.packs);
        let is_useful = |pack| {
            let usage = usage.get(pack);
            usage.is_some_and(|it| it.has_kept && !it.has_replaced && !it.has_lost)
        };
        let useless = self.packs.keys().filter(|pack| !is_useful(pack));
        self.retire(writer, useless.copied().collect())
    }

    /// Lists those of the packs in a tombstone that no usable one lists.
    fn retire(&mut self, writer: &mut WriterLock, mut packs: Vec<ObjectId>) -> Result<(), Error> {
        packs.retain(|pack| !self.tombstones.retired.contains(pack));
        if self.mode == Mode::Real {
            publish_tombstones(self.repository, writer, &packs)?;
        }
        self.tombstones.retired.extend(&packs);
        self.copies.index.retire_packs(&self.tombstones.retired);
        self.report.retired.extend(packs);
        Ok(())
    }

    /// The size of the packs with a tombstone, without those that stay because of a lost blob.
    fn bytes_waiting(&self) -> u64 {
        let usage = self.copies.usage(&self.packs);
        let stays = |pack| usage.get(pack).is_some_and(|usage| usage.has_lost);
        let retired = self.packs.iter();
        let retired = retired.filter(|(pack, _)| self.tombstones.retired.contains(pack));
        let waiting = retired.filter(|(pack, _)| !stays(pack));
        waiting.map(|(_, len)| len).sum()
    }

    /// The report, or the failure of the run with it.
    fn finish(
        mut self,
        outcome: Result<(), Error>,
    ) -> Result<PruneReport, Interrupted<PruneReport>> {
        self.report.bytes_waiting = self.bytes_waiting();
        // Naming the backups needs the storage, which may be what failed.
        let (mut affected, unnamed) = match self.affected_backups() {
            Ok(affected) => (affected, None),
            Err(error) => (BTreeMap::new(), Some(error)),
        };
        self.report.is_affected_unknown = unnamed.is_some();
        let damage = std::mem::take(&mut self.copies.damage).into_iter();
        let damaged = damage.map(|(pack, error)| DamagedPack {
            pack,
            error,
            backups: affected.remove(&pack).unwrap_or_default(),
        });
        self.report.damaged = damaged.collect();
        self.report.retired.sort_unstable();
        self.report.unusable_tombstones = self.tombstones.unusable;
        match outcome.err().or(unnamed) {
            None => Ok(self.report),
            Some(error) => {
                let has_news = self.report.has_something_to_tell();
                let report = has_news.then(|| Box::new(self.report));
                Err(Interrupted { error, report })
            }
        }
    }
}
