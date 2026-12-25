//! Deleting published files. Nothing else in this crate does that.
//!
//! What is deleted here is gone for good, so every function takes the locks that it needs, and
//! the decision what to delete is made by the caller under the same locks.

use imgtool_format::header::ObjectId;

use crate::error::{Error, StorageOp};
use crate::repository::{Repository, files};
use crate::storage::{LockHandle, LockMode, LockName, ObjectName};

/// The writer lock: nobody else publishes or deletes files.
pub(crate) struct WriterLock(Box<dyn LockHandle>);

impl WriterLock {
    /// Fails like [`Repository::start_session`].
    pub(crate) fn take(repository: &Repository) -> Result<Self, Error> {
        repository.lock_for_writing().map(Self)
    }

    /// Fails if the lock may have been lost.
    pub(crate) fn confirm(&mut self) -> Result<(), Error> {
        self.0
            .confirm()
            .map_err(|source| Error::storage(StorageOp::ConfirmLock, source))
    }
}

/// The exclusive readers lock: nobody reads what may be deleted.
pub(crate) struct NoReaders(#[expect(dead_code, reason = "held until drop")] Box<dyn LockHandle>);

impl NoReaders {
    pub(crate) fn lock(repository: &Repository) -> Result<Self, Error> {
        repository
            .storage()
            .lock(LockName::Readers, LockMode::Exclusive)
            .map_err(|source| Error::storage(StorageOp::Lock, source))?
            .map(Self)
            .ok_or(Error::Locked)
    }
}

/// Deletes the manifests of these backups and makes that durable.
pub(crate) fn remove_manifests(
    repository: &Repository,
    (writer, _): (&mut WriterLock, &NoReaders),
    backups: &[ObjectId],
) -> Result<(), Error> {
    writer.confirm()?;
    let storage = repository.storage();
    let names: Vec<_> = backups.iter().copied().map(ObjectName::Manifest).collect();
    let mut removed = 0;
    let result = names.iter().try_for_each(|name| {
        storage
            .remove(name)
            .map_err(|source| Error::storage(StorageOp::Remove, source))?;
        removed += 1;
        Ok(())
    });
    let result = result.and_then(|()| files::sync_names(storage, &names));
    result.map_err(|error| match removed {
        0 => error,
        _ => Error::PartlyForgotten {
            forgotten: backups[..removed].to_vec(),
            source: Box::new(error),
        },
    })
}

/// Deletes damaged tombstones and makes that durable. Those that replace them must be durable.
/// Needs no exclusive readers lock, because readers can do without tombstones.
pub(crate) fn remove_tombstones(
    repository: &Repository,
    writer: &mut WriterLock,
    names: &[ObjectName],
) -> Result<(), Error> {
    if names.is_empty() {
        return Ok(());
    }
    writer.confirm()?;
    let storage = repository.storage();
    for name in names {
        storage
            .remove(name)
            .map_err(|source| Error::storage(StorageOp::Remove, source))?;
    }
    files::sync_names(storage, names)
}
