//! Listing valid and damaged backups.

use imgtool_format::header::ObjectId;
use imgtool_format::manifest::{BackupInfo, MAX_MANIFEST_LEN, Manifest};

use crate::error::Error;
use crate::reader::check_still_there;
use crate::repository::{Repository, files};
use crate::storage::{ObjectKind, ObjectName};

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
}

impl Backup {
    fn new(manifest: &Manifest) -> Self {
        Self {
            id: manifest.backup_id(),
            info: manifest.content().info.clone(),
        }
    }
}

/// A manifest that cannot be used.
#[derive(Debug)]
pub struct DamagedBackup {
    pub file: ObjectName,
    /// [`Error::Corrupt`], or [`Error::Unsupported`] if a newer version wrote it.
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
        for (id, _) in files::list_files(self.storage(), ObjectKind::Manifest)? {
            let file = ObjectName::Manifest(id);
            match self.manifest(&id) {
                Ok(manifest) => list.valid.push(Backup::new(&manifest)),
                Err(error) if is_damage(&error) => list.damaged.push(DamagedBackup { file, error }),
                Err(error) => return Err(error),
            }
        }
        list.valid
            .sort_by_key(|backup| (backup.info.created, backup.id));
        Ok(list)
    }

    /// Reads the manifest of one backup.
    pub fn manifest(&self, id: &ObjectId) -> Result<Manifest, Error> {
        let name = ObjectName::Manifest(*id);
        let file = files::read_file(self.storage(), &name, MAX_MANIFEST_LEN)
            .map_err(|error| check_still_there(self, error))?;
        Manifest::parse(&file, self.id(), *id, self.config().chunk_size())
            .map_err(|error| Error::format(name, error))
    }
}

/// Whether an error concerns only the file that was read, not the whole repository.
const fn is_damage(error: &Error) -> bool {
    matches!(error, Error::Corrupt { .. } | Error::Unsupported { .. })
}
