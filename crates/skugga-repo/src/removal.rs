//! Deleting published files. Nothing else in this crate does that.
//!
//! What is deleted here is gone for good, so every function takes the locks that it needs, and
//! the decision what to delete is made by the caller under the same locks.
//!
//! A server can give up a lock at any time, and deleting a file that another program has open is
//! tried for seconds. So the locks are checked again right before each deletion. A lock that is
//! lost ends the operation, and is never taken again in it.

use std::time::SystemTime;

use skugga_format::header::ObjectId;

use crate::error::{Error, StorageOp};
use crate::prune::Permit;
use crate::reader::blame_file;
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

    /// Right after [`confirm`](Self::confirm), this is the time by the clock of the storage.
    pub(crate) fn modified(&self) -> Result<SystemTime, Error> {
        self.0
            .modified()
            .map_err(|source| Error::storage(StorageOp::Modified, source))
    }
}

/// The exclusive readers lock: nobody reads what may be deleted.
pub(crate) struct NoReaders(Box<dyn LockHandle>);

impl NoReaders {
    pub(crate) fn lock(repository: &Repository) -> Result<Self, Error> {
        repository
            .storage()
            .lock(LockName::Readers, LockMode::Exclusive)
            .map_err(|source| Error::storage(StorageOp::Lock, source))?
            .map(Self)
            .ok_or(Error::Locked)
    }

    /// Fails if the lock may have been lost.
    fn check(&self) -> Result<(), Error> {
        self.0
            .check()
            .map_err(|source| Error::storage(StorageOp::ConfirmLock, source))
    }
}

/// What has to be held while files are deleted: always the writer lock, and for most files the
/// other one too.
type Locks<'a> = (&'a mut WriterLock, Option<&'a NoReaders>);

/// Fails if one of the locks may have been lost.
fn check((writer, readers): &mut Locks<'_>) -> Result<(), Error> {
    writer.confirm()?;
    readers.map_or(Ok(()), NoReaders::check)
}

/// Deletes the manifests of these backups and makes that durable.
pub(crate) fn remove_manifests(
    repository: &Repository,
    (writer, readers): (&mut WriterLock, &NoReaders),
    backups: &[ObjectId],
) -> Result<(), Error> {
    let mut locks = (writer, Some(readers));
    let storage = repository.storage();
    let names: Vec<_> = backups.iter().copied().map(ObjectName::Manifest).collect();
    let mut removed = 0;
    let result = names.iter().try_for_each(|name| {
        check(&mut locks)?;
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

/// A file that was to be deleted and is still there. Others may have been deleted.
#[derive(Debug)]
pub struct Undeleted {
    pub file: ObjectName,
    pub error: Error,
}

/// What a call has done, also if it failed.
#[derive(Default)]
pub(crate) struct Removed {
    /// The files that are gone.
    pub(crate) files: Vec<ObjectName>,
    pub(crate) undeleted: Vec<Undeleted>,
}

/// Deletes packs and makes that durable. Those that cannot be deleted do not make it fail.
pub(crate) fn remove_packs(
    repository: &Repository,
    (writer, readers): (&mut WriterLock, &NoReaders),
    permits: &[Permit],
) -> (Removed, Result<(), Error>) {
    let names = permits.iter().map(|it| ObjectName::Pack(it.pack()));
    let names: Vec<_> = names.collect();
    remove(repository, (writer, Some(readers)), &names)
}

/// Deletes index files like [`remove_packs`]. Each must be superseded by one that is durable and
/// stays.
pub(crate) fn remove_indexes(
    repository: &Repository,
    (writer, readers): (&mut WriterLock, &NoReaders),
    ids: &[ObjectId],
) -> (Removed, Result<(), Error>) {
    let names: Vec<_> = ids.iter().copied().map(ObjectName::Index).collect();
    remove(repository, (writer, Some(readers)), &names)
}

/// Deletes tombstones like [`remove_packs`]. The packs of each must be gone.
pub(crate) fn remove_used_up_tombstones(
    repository: &Repository,
    (writer, readers): (&mut WriterLock, &NoReaders),
    names: &[ObjectName],
) -> (Removed, Result<(), Error>) {
    remove(repository, (writer, Some(readers)), names)
}

/// Deletes damaged tombstones like [`remove_packs`]. Those that replace them must be durable.
/// Needs no exclusive readers lock, because readers can do without tombstones.
pub(crate) fn remove_tombstones(
    repository: &Repository,
    writer: &mut WriterLock,
    names: &[ObjectName],
) -> (Removed, Result<(), Error>) {
    remove(repository, (writer, None), names)
}

/// Goes on after a file that cannot be deleted, because otherwise it would keep all others. Fails
/// if the whole storage did, or if a lock was lost.
fn remove(
    repository: &Repository,
    locks: Locks<'_>,
    names: &[ObjectName],
) -> (Removed, Result<(), Error>) {
    let mut removed = Removed::default();
    let result = remove_into(&mut removed, repository, locks, names);
    (removed, result)
}

fn remove_into(
    removed: &mut Removed,
    repository: &Repository,
    mut locks: Locks<'_>,
    names: &[ObjectName],
) -> Result<(), Error> {
    if names.is_empty() {
        return Ok(());
    }
    // The locks say nothing about the path, and much time may have passed.
    repository.expect_present()?;
    let storage = repository.storage();
    for &file in names {
        check(&mut locks)?;
        match storage.remove(&file) {
            Ok(()) => removed.files.push(file),
            Err(source) => {
                let error = Error::storage(StorageOp::Remove, source);
                let error = blame_file(repository, error)?;
                // Trying took time, and nothing may check the locks after the last file.
                check(&mut locks)?;
                removed.undeleted.push(Undeleted { file, error });
            }
        }
    }
    files::sync_names(storage, &removed.files)
}
