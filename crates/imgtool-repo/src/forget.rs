//! Forgetting backups.

use imgtool_format::header::ObjectId;

use crate::error::Error;
use crate::removal::{NoReaders, WriterLock, remove_manifests};
use crate::repository::Repository;

impl Repository {
    /// Deletes the manifests of these backups, which cannot be undone. Everything else stays, so
    /// this frees no space.
    ///
    /// A damaged manifest is deleted too. One that a newer version wrote or that cannot be read
    /// is refused with [`Error::Unsupported`] or [`Error::Storage`], because the backup may be
    /// intact, and an id that no backup has with [`Error::InvalidArgument`]. All of them are
    /// checked before the first one is deleted. If deleting fails later, the error is
    /// [`Error::PartlyForgotten`].
    ///
    /// Fails like [`start_session`](Self::start_session), and also with [`Error::Locked`] while
    /// somebody reads from the repository.
    pub fn forget(&self, backups: &[ObjectId]) -> Result<(), Error> {
        let mut writer = WriterLock::take(self)?;
        let readers = NoReaders::lock(self)?;
        let known = self.manifest_ids()?;
        let mut chosen = backups.to_vec();
        chosen.sort_unstable();
        chosen.dedup();
        if chosen.iter().any(|id| !known.contains(id)) {
            let detail = "no backup has this id";
            return Err(Error::InvalidArgument { detail });
        }
        chosen
            .iter()
            .try_for_each(|id| self.expect_useless_or_valid(id))?;
        remove_manifests(self, (&mut writer, &readers), &chosen)
    }

    /// Refuses a manifest of which it is not known what it is.
    fn expect_useless_or_valid(&self, backup: &ObjectId) -> Result<(), Error> {
        match self.manifest(backup) {
            Ok(_) | Err(Error::Corrupt { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }
}
