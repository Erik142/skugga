//! Marking packs with damaged blobs, so that later backups store those blobs again.

use std::collections::{BTreeSet, HashSet};

use imgtool_format::header::ObjectId;

use super::{DamagedObject, EntryKey, Extent, Verifier, VerifyReport};
use crate::cancel::CancelToken;
use crate::error::{Error, Interrupted};
use crate::removal::{Undeleted, WriterLock, remove_tombstones};
use crate::repository::{Repository, files};
use crate::storage::{ObjectKind, ObjectName};
use crate::tombstones::{Tombstones, UnusableTombstone, publish_tombstones};

/// What [`Repository::retire_damaged`] found and did.
#[derive(Debug)]
pub struct RetireReport {
    /// What was found before anything was written.
    pub verified: VerifyReport,
    /// The packs in the new tombstones, in ascending order.
    pub retired: Vec<ObjectId>,
    /// Damaged tombstones that were deleted.
    pub deleted: Vec<ObjectName>,
    /// Damaged tombstones that could not be deleted.
    pub undeleted: Vec<Undeleted>,
}

impl Repository {
    /// Like [`verify`](Self::verify) without options, but also reads the blobs that no backup
    /// refers to, and writes a tombstone for the packs with a copy that is damaged or cannot be
    /// read. Later backups store again what is only in such packs.
    ///
    /// Then deletes the damaged tombstones, which are no longer needed, unless an index file could
    /// not be used, because then not every blob was read. A damaged one may also mark a pack that
    /// no index lists, so before that all such packs get a tombstone. A tombstone that could not
    /// be read may be intact, and stays.
    ///
    /// Fails like [`start_session`](Self::start_session), and with [`Error::Unsupported`] if any
    /// manifest, index file or tombstone has a higher minor version than this program writes.
    /// Cancelling has no effect once everything was read.
    pub fn retire_damaged(&self, cancel: &CancelToken) -> Result<RetireReport, Error> {
        self.retire_damaged_reporting(cancel).map_err(|it| it.error)
    }

    /// Like [`retire_damaged`](Self::retire_damaged), but a failure after everything was read
    /// comes with what was found and done.
    pub fn retire_damaged_reporting(
        &self,
        cancel: &CancelToken,
    ) -> Result<RetireReport, Interrupted<RetireReport>> {
        // From now on, no other process writes or deletes a tombstone.
        let mut writer = WriterLock::take(self)?;
        let _readers = self.lock_for_reading()?;
        self.expect_known_versions(&self.manifest_ids()?)?;
        let tombstones = Tombstones::read(self)?;
        let verifier = self.check(&[], Extent::EveryCopy, cancel)?;
        cancel.check()?;

        let mut done = Done::default();
        let outcome = self.retire_and_delete(&mut writer, (&verifier, tombstones), &mut done);
        let report = RetireReport {
            verified: verifier.into_report(),
            retired: done.retired,
            deleted: done.deleted,
            undeleted: done.undeleted,
        };
        match outcome {
            Ok(()) => Ok(report),
            Err(error) => {
                let has_news = !report.verified.findings.is_empty() || !report.retired.is_empty();
                let report = has_news.then(|| Box::new(report));
                Err(Interrupted { error, report })
            }
        }
    }

    fn retire_and_delete(
        &self,
        writer: &mut WriterLock,
        (verifier, tombstones): (&Verifier<'_>, Tombstones),
        done: &mut Done,
    ) -> Result<(), Error> {
        let damaged = match verifier.has_read_everything() {
            true => damaged_files(tombstones.unusable),
            false => Vec::new(),
        };
        let mut retired = verifier.bad_packs();
        // A damaged tombstone may be all that marks a bad pack that no index lists.
        if !damaged.is_empty() {
            retired.extend(verifier.unlisted_packs()?);
            retired.sort_unstable();
            retired.dedup();
        }
        retired.retain(|pack| !tombstones.retired.contains(pack));
        publish_tombstones(self, writer, &retired)?;
        done.retired = retired;
        done.undeleted = remove_tombstones(self, writer, &damaged)?;
        done.deleted = damaged;
        let left = &done.undeleted;
        done.deleted
            .retain(|file| left.iter().all(|it| it.file != *file));
        Ok(())
    }
}

/// What `--retire-damaged` has changed.
#[derive(Default)]
struct Done {
    retired: Vec<ObjectId>,
    deleted: Vec<ObjectName>,
    undeleted: Vec<Undeleted>,
}

/// The tombstones that are damaged. One that could not be read may be intact, and stays.
fn damaged_files(unusable: Vec<UnusableTombstone>) -> Vec<ObjectName> {
    let unusable = unusable.into_iter();
    let damaged = unusable.filter(|it| matches!(it.error, Error::Corrupt { .. }));
    damaged.map(|it| it.file).collect()
}

impl Verifier<'_> {
    /// The packs with a bad copy or bad metadata, in ascending order, without those that are gone.
    fn bad_packs(&self) -> Vec<ObjectId> {
        let bad = self.index.keys().filter(|&key| self.bad.contains(key));
        let pack = |key: EntryKey| self.index.location(key).pack;
        let mut packs: BTreeSet<_> = bad.map(pack).collect();
        packs.extend(&self.bad_metadata);
        let is_there = |pack: &ObjectId| {
            let finding = self.findings.file(ObjectName::Pack(*pack));
            finding.is_none_or(|it| !matches!(self.findings.list[it].error, Error::Missing { .. }))
        };
        packs.into_iter().filter(is_there).collect()
    }

    /// The packs that no index lists.
    fn unlisted_packs(&self) -> Result<Vec<ObjectId>, Error> {
        let indexed: HashSet<_> = self.index.packs().map(|(pack, _)| pack).collect();
        let storage = self.repository.storage();
        let listed = files::list_files(storage, ObjectKind::Pack)?;
        let listed = listed.into_iter().map(|(id, _)| id);
        let linked = files::list_irregular(storage, ObjectKind::Pack)?;
        let linked = linked.into_iter().filter_map(|name| match name {
            ObjectName::Pack(id) => Some(id),
            _ => None,
        });
        let packs = listed.chain(linked);
        Ok(packs.filter(|pack| !indexed.contains(pack)).collect())
    }

    /// Whether every index file could be used, so that no blob is unknown.
    fn has_read_everything(&self) -> bool {
        let is_index =
            |object: &DamagedObject| matches!(object, DamagedObject::File(ObjectName::Index(_)));
        !self.findings.list.iter().any(|it| is_index(&it.object))
    }
}
