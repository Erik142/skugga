//! Marking packs with damaged blobs, so that later backups store those blobs again.

use std::collections::BTreeSet;

use imgtool_format::header::ObjectId;

use super::{DamagedObject, EntryKey, Extent, Verifier, VerifyReport};
use crate::cancel::CancelToken;
use crate::error::Error;
use crate::removal::{Undeleted, WriterLock, remove_tombstones};
use crate::repository::Repository;
use crate::storage::ObjectName;
use crate::tombstones::{Tombstones, publish_tombstones};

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
    /// not be used, because then not every blob was read. A tombstone that could not be read may
    /// be intact, and stays.
    ///
    /// Fails like [`start_session`](Self::start_session), and with [`Error::Unsupported`] if any
    /// manifest, index file or tombstone has a higher minor version than this program writes.
    /// Cancelling has no effect once everything was read.
    pub fn retire_damaged(&self, cancel: &CancelToken) -> Result<RetireReport, Error> {
        // From now on, no other process writes or deletes a tombstone.
        let mut writer = WriterLock::take(self)?;
        let _readers = self.lock_for_reading()?;
        self.expect_known_versions(&self.manifest_ids()?)?;
        let tombstones = Tombstones::read(self)?;
        let verifier = self.check(&[], Extent::EveryCopy, cancel)?;
        cancel.check()?;

        let mut retired = verifier.bad_packs();
        retired.retain(|pack| !tombstones.retired.contains(pack));
        publish_tombstones(self, &mut writer, &retired)?;
        let mut deleted = Vec::new();
        if verifier.has_read_everything() {
            let unusable = tombstones.unusable.into_iter();
            let damaged = unusable.filter(|it| matches!(it.error, Error::Corrupt { .. }));
            deleted.extend(damaged.map(|it| it.file));
        }
        let undeleted = remove_tombstones(self, &mut writer, &deleted)?;
        deleted.retain(|file| undeleted.iter().all(|it| it.file != *file));
        Ok(RetireReport {
            verified: verifier.into_report(),
            retired,
            deleted,
            undeleted,
        })
    }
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

    /// Whether every index file could be used, so that no blob is unknown.
    fn has_read_everything(&self) -> bool {
        let is_index =
            |object: &DamagedObject| matches!(object, DamagedObject::File(ObjectName::Index(_)));
        !self.findings.list.iter().any(|it| is_index(&it.object))
    }
}
