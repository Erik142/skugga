//! Listing valid and damaged backups, and finding them by the start of their id.

use std::ops::RangeInclusive;

use skugga_format::header::{FileKind, ObjectId};
use skugga_format::manifest::{BackupInfo, MAX_MANIFEST_LEN, Manifest, UnreadableRanges};

use crate::error::{Error, StorageOp};
use crate::reader::{blame_file, check_still_there};
use crate::repository::{Repository, files};
use crate::storage::{ObjectKind, ObjectName};

/// Digits that the start of an id must have to choose a backup, and digits of a whole id.
const PREFIX_DIGITS: RangeInclusive<usize> = 4..=32;

/// The backups of a repository.
#[derive(Debug)]
pub struct BackupList {
    /// Sorted by creation time.
    pub valid: Vec<Backup>,
    pub damaged: Vec<DamagedBackup>,
}

/// A backup with a valid manifest. [`Repository::manifest`] gives the details.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub id: ObjectId,
    pub info: BackupInfo,
    /// The size of the disk that was backed up.
    pub disk_bytes: u64,
    /// What could not be read from the source and is stored as zeros.
    pub unreadable_bytes: u64,
    /// How many applications failed to prepare their files for the snapshot of the disk.
    pub failed_writers: u32,
}

impl Backup {
    /// What a listing shows of a manifest.
    pub fn new(manifest: &Manifest) -> Self {
        Self {
            id: manifest.backup_id(),
            info: manifest.content().info.clone(),
            disk_bytes: disk_bytes(manifest),
            unreadable_bytes: unreadable_bytes(manifest),
            failed_writers: failed_writers(manifest),
        }
    }
}

fn unreadable_bytes(manifest: &Manifest) -> u64 {
    let unreadable = manifest.content().unreadable.iter();
    unreadable.map(UnreadableRanges::total_len).sum()
}

fn failed_writers(manifest: &Manifest) -> u32 {
    let failed = &manifest.content().failed_writers;
    failed.as_ref().map_or(0, |failed| failed.total)
}

fn disk_bytes(manifest: &Manifest) -> u64 {
    let disk = &manifest.content().disk;
    let sector = disk.logical_sector_size.into();
    disk.total_sectors.saturating_mul(sector)
}

/// A manifest that cannot be used.
#[derive(Debug)]
pub struct DamagedBackup {
    pub file: ObjectName,
    /// [`Error::Corrupt`], [`Error::Foreign`], [`Error::Unsupported`] if a newer version wrote it,
    /// or the reason why the file could not be read.
    pub error: Error,
}

impl Repository {
    /// Reads all manifests, but does not check whether the content of the backups is intact.
    ///
    /// Holds the shared readers lock meanwhile, and fails with [`Error::Locked`] while
    /// something is being removed.
    pub fn backups(&self) -> Result<BackupList, Error> {
        let _lock = self.lock_for_reading()?;
        let mut list = BackupList {
            valid: Vec::new(),
            damaged: Vec::new(),
        };
        // Listed first, so that the check in `manifest_ids` covers this listing too.
        let linked = self.linked_damage()?;
        for id in self.manifest_ids()? {
            let file = ObjectName::Manifest(id);
            let result = self.manifest(&id).map_err(|error| blame_file(self, error));
            match result {
                Ok(manifest) => list.valid.push(Backup::new(&manifest)),
                Err(blamed) => list.damaged.push(DamagedBackup {
                    file,
                    error: blamed?,
                }),
            }
        }
        list.damaged.extend(linked);
        list.valid
            .sort_by_key(|backup| (backup.info.created, backup.id));
        Ok(list)
    }

    /// Manifests that are links or directories, which [`Self::manifest_ids`] leaves out.
    fn linked_damage(&self) -> Result<Vec<DamagedBackup>, Error> {
        let linked = files::list_irregular(self.storage(), ObjectKind::Manifest)?;
        let damaged = linked.into_iter().map(|file| DamagedBackup {
            file,
            error: files::not_regular(),
        });
        Ok(damaged.collect())
    }

    /// The ids of the manifests that are links or directories.
    pub(crate) fn linked_manifest_ids(&self) -> Result<Vec<ObjectId>, Error> {
        let linked = files::list_irregular(self.storage(), ObjectKind::Manifest)?;
        let ids = linked.into_iter().filter_map(|name| match name {
            ObjectName::Manifest(id) => Some(id),
            _ => None,
        });
        Ok(ids.collect())
    }

    /// The ids of all backups that start with `prefix`, in ascending order. Only the names of the
    /// manifests are read, so a backup may turn out to be damaged.
    ///
    /// Refuses anything but 4 to 32 hex digits, of either case, with [`Error::InvalidArgument`].
    /// Fails with [`Error::Locked`] while something is being removed.
    pub fn backups_with_prefix(&self, prefix: &str) -> Result<Vec<ObjectId>, Error> {
        let is_hex = prefix.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !is_hex || !PREFIX_DIGITS.contains(&prefix.len()) {
            return Err(Error::InvalidArgument {
                detail: "a backup is given by 4 to 32 hex digits",
            });
        }
        let prefix = prefix.to_ascii_lowercase();
        let _lock = self.lock_for_reading()?;
        // Listed first, so that the check in `manifest_ids` covers this listing too.
        let mut ids = self.linked_manifest_ids()?;
        ids.extend(self.manifest_ids()?);
        let ids = ids.into_iter();
        let mut found: Vec<_> = ids
            .filter(|id| id.to_string().starts_with(&prefix))
            .collect();
        found.sort_unstable();
        Ok(found)
    }

    /// Whether there are packs but no directory for manifests, which looks like a repository
    /// without backups. See [`Storage::has_manifest_directory`](crate::storage::Storage).
    pub fn is_missing_manifests(&self) -> Result<bool, Error> {
        let has_directory = self.storage().has_manifest_directory();
        if has_directory.map_err(|source| Error::storage(StorageOp::List, source))? {
            return Ok(false);
        }
        let packs = files::list_files(self.storage(), ObjectKind::Pack)?;
        Ok(!packs.is_empty())
    }

    /// The ids of all backups, in no particular order. The caller holds a lock.
    pub(crate) fn manifest_ids(&self) -> Result<Vec<ObjectId>, Error> {
        let files = files::list_files(self.storage(), ObjectKind::Manifest)?;
        // An empty directory in place of the repository would have no backups.
        self.expect_present()?;
        Ok(files.into_iter().map(|(id, _)| id).collect())
    }

    /// Reads the manifest of one backup.
    pub fn manifest(&self, id: &ObjectId) -> Result<Manifest, Error> {
        let name = ObjectName::Manifest(*id);
        let file = files::read_file(self.storage(), &name, MAX_MANIFEST_LEN)
            .map_err(|error| check_still_there(self, error))?;
        Manifest::parse(&file, self.id(), *id, self.config().chunk_size())
            .map_err(|error| files::parse_error(self, (name, FileKind::Manifest), &file, error))
    }
}
