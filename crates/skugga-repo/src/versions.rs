//! Leaving a repository alone that a newer program writes to (format.md section 10).

use skugga_format::Feature;
use skugga_format::header::{FileHeader, ObjectId};

use crate::error::Error;
use crate::reader::{blame_file, read_index};
use crate::repository::{Repository, files};
use crate::storage::ObjectKind;
use crate::tombstones::Tombstones;

/// Takes the minor version of a file. Fails if this version must not write to the repository,
/// because it could drop information that it does not know.
pub(crate) fn expect_known(minor_version: u16) -> Result<(), Error> {
    let own = ObjectId::from_bytes([0; 16]);
    if minor_version > FileHeader::new(own, own).minor_version {
        let what = Feature::MinorVersion(minor_version);
        return Err(Error::Unsupported { what });
    }
    Ok(())
}

impl Repository {
    /// Checks the versions of these manifests, all index files and all tombstones. Fails with
    /// [`Error::Unsupported`] too if this version cannot read one of them because a newer one wrote
    /// it. The version of a file that is damaged or cannot be read is not known, and the caller
    /// decides what that means.
    pub(crate) fn expect_known_versions(&self, backups: &[ObjectId]) -> Result<(), Error> {
        for id in backups {
            match self.manifest(id) {
                Ok(manifest) => expect_known(manifest.minor_version())?,
                Err(error @ Error::Unsupported { .. }) => return Err(error),
                Err(error) => drop(blame_file(self, error)?),
            }
        }
        for (id, _) in files::list_files(self.storage(), ObjectKind::Index)? {
            let index = read_index(self, id)?;
            index.map_or(Ok(()), |index| expect_known(index.minor_version()))?;
        }
        Tombstones::read(self)?.expect_known_versions()
    }
}
