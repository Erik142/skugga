//! Forgetting backups.

use skugga_format::header::ObjectId;

use crate::error::Error;
use crate::removal::{NoReaders, WriterLock, remove_manifests};
use crate::repository::{Repository, files};
use crate::storage::ObjectKind;

impl Repository {
    /// Deletes the manifests of these backups, which cannot be undone. Everything else stays, so
    /// this frees no space.
    ///
    /// A damaged manifest is deleted too. One that a newer version wrote, that belongs to another
    /// repository or that cannot be read is refused with [`Error::Unsupported`],
    /// [`Error::Foreign`] or [`Error::Storage`], because the backup may be intact, and an id that
    /// no backup has with [`Error::InvalidArgument`]. All of them are checked before the first one
    /// is deleted. If deleting fails later, the error is [`Error::PartlyForgotten`].
    ///
    /// Nothing is deleted either, and the error is [`Error::Unsupported`], if any manifest, index
    /// file or tombstone has a higher major or minor version than this program writes.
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
        // A link may lead to an intact backup, like a manifest that cannot be read.
        let linked = self.linked_manifest_ids()?;
        if chosen.iter().any(|id| linked.contains(id)) {
            return Err(files::not_regular());
        }
        if chosen.iter().any(|id| !known.contains(id)) {
            let detail = "no backup has this id";
            return Err(Error::InvalidArgument { detail });
        }
        chosen
            .iter()
            .try_for_each(|id| self.expect_useless_or_valid(id))?;
        self.expect_known_versions(&known)?;
        let mut others = known;
        others.retain(|id| !chosen.contains(id));
        self.make_durable(others)?;
        remove_manifests(self, (&mut writer, &readers), &chosen)
    }

    /// Makes durable what these backups need.
    fn make_durable(&self, backups: Vec<ObjectId>) -> Result<(), Error> {
        let list = |kind| files::list_files(self.storage(), kind);
        let ids = |files: Vec<(ObjectId, u64)>| files.into_iter().map(|(id, _)| id);
        let indexes = ids(list(ObjectKind::Index)?);
        let packs = ids(list(ObjectKind::Pack)?);
        files::sync_backups(self.storage(), backups.into_iter(), indexes, packs)
    }

    /// Refuses a manifest of which it is not known what it is.
    fn expect_useless_or_valid(&self, backup: &ObjectId) -> Result<(), Error> {
        match self.manifest(backup) {
            Ok(_) | Err(Error::Corrupt { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }
}
