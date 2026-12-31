//! Reading and verifying blobs.

use std::collections::HashSet;
use std::fmt;
use std::io::ErrorKind;
use std::ops::Range;
use std::sync::{Mutex, PoisonError};

use skugga_format::blob::{BlobId, BlobType};
use skugga_format::header::{FileKind, ObjectId};
use skugga_format::index::{Index, MAX_INDEX_LEN};

use crate::error::{Error, MissingObject, StorageOp};
use crate::mem_index::{BlobLocation, MemIndex};
use crate::repository::{Repository, files};
use crate::storage::{LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile};
use crate::tombstones::{Tombstones, UnusableTombstone};

/// An index file that cannot be used.
#[derive(Debug)]
pub struct DamagedIndex {
    pub file: ObjectName,
    /// [`Error::Corrupt`], [`Error::Foreign`], or the reason why the file could not be read.
    pub error: Error,
}

/// Reads blobs of a repository as it was when the reader was created.
pub struct BlobReader<'r> {
    pub(crate) repository: &'r Repository,
    pub(crate) index: MemIndex,
    pub(crate) damaged: Vec<DamagedIndex>,
    /// Held until drop; `None` inside a session, which the writer lock protects. The mutex keeps
    /// the reader `Sync`, which a lock handle is not.
    lock: Option<Mutex<Box<dyn LockHandle>>>,
}

/// An open pack. What is read from it is not checked.
pub struct PackReader {
    name: ObjectName,
    file: Box<dyn ReadFile>,
}

impl fmt::Debug for PackReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PackReader")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl PackReader {
    /// Reads a range of bytes, for which it needs as much memory.
    pub fn read(&mut self, range: Range<u64>) -> Result<Vec<u8>, Error> {
        let len = range.end.saturating_sub(range.start);
        let len = usize::try_from(len).map_err(|_| Error::InvalidArgument {
            detail: "the range is larger than the address space",
        })?;
        let mut bytes = vec![0; len];
        read_at(self.file.as_mut(), self.name, range.start, &mut bytes)?;
        Ok(bytes)
    }
}

impl fmt::Debug for BlobReader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobReader")
            .field("repository", &self.repository)
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl Repository {
    /// Loads the index, which needs up to 64 bytes of memory per stored blob.
    ///
    /// The reader holds the shared readers lock until it is dropped, so that nothing it may
    /// read is removed. Fails with [`Error::Locked`] while something is being removed.
    ///
    /// Index files that cannot be used are left out and reported by
    /// [`BlobReader::damaged_indexes`]. One that a newer version wrote is refused with
    /// [`Error::Unsupported`].
    pub fn reader(&self) -> Result<BlobReader<'_>, Error> {
        let lock = self.lock_for_reading()?;
        let mut reader = BlobReader::load(self).map_err(|error| check_still_there(self, error))?;
        reader.lock = Some(Mutex::new(lock));
        Ok(reader)
    }

    pub(crate) fn lock_for_reading(&self) -> Result<Box<dyn LockHandle>, Error> {
        // Taking the lock may create its file.
        self.expect_present()?;
        self.storage()
            .lock(LockName::Readers, LockMode::Shared)
            .map_err(|source| Error::storage(StorageOp::Lock, source))?
            .ok_or(Error::Locked)
    }
}

/// A file is also not found if the whole repository disappeared, for example with its share.
/// That is a storage failure, not a missing file.
pub(crate) fn check_still_there(repository: &Repository, error: Error) -> Error {
    if !matches!(error, Error::Missing { .. }) {
        return error;
    }
    repository.expect_present().err().unwrap_or(error)
}

/// Decides what an error in reading one file means: `Ok` if the rest of the repository can still
/// be used without that file, `Err` if the whole storage failed.
pub(crate) fn blame_file(repository: &Repository, error: Error) -> Result<Error, Error> {
    match error {
        Error::Missing { .. } => repository.expect_present().map(|()| error),
        Error::Storage { .. } if repository.expect_present().is_err() => Err(error),
        error => Ok(error),
    }
}

/// Reads part of a file that should be long enough for it.
pub(crate) fn read_at(
    file: &mut dyn ReadFile,
    name: ObjectName,
    offset: u64,
    buf: &mut [u8],
) -> Result<(), Error> {
    file.read_exact_at(offset, buf)
        .map_err(|source| match source.kind() {
            ErrorKind::UnexpectedEof => Error::Corrupt {
                object: name,
                detail: "pack is too short",
            },
            _ => Error::storage(StorageOp::Read, source),
        })
}

/// Reads a copy of a blob from its pack and checks that it has the right id.
pub(crate) fn read_record(
    repository: &Repository,
    pack: &mut dyn ReadFile,
    location: &BlobLocation,
) -> Result<Vec<u8>, Error> {
    let name = ObjectName::Pack(location.pack);
    let entry = &location.entry;
    // The index only accepts lengths within the limits, at most a few MiB.
    let mut record = vec![0; entry.info.record_len() as usize];
    read_at(pack, name, entry.offset.into(), &mut record)?;
    entry
        .decode_blob(&record, repository.config().chunk_size())
        .map_err(|error| Error::format(name, error))
}

/// Asks the storage whether a pack exists with this length.
pub(crate) fn expect_pack(
    repository: &Repository,
    pack: ObjectId,
    expected_len: Option<u64>,
) -> Result<(), Error> {
    let name = ObjectName::Pack(pack);
    match repository.storage().len(&name) {
        Ok(len) if Some(len) == expected_len => Ok(()),
        Ok(_) => Err(Error::Corrupt {
            object: name,
            detail: "pack has the wrong length",
        }),
        Err(error) if error.kind() == ErrorKind::NotFound => Err(Error::Missing {
            object: MissingObject::File(name),
        }),
        Err(source) => Err(Error::storage(StorageOp::Len, source)),
    }
}

/// The inner error concerns only this file, and other files may list the same blobs. An index of
/// a newer version is an outer error, because ignoring it could hide what it changes.
pub(crate) fn read_index(
    repository: &Repository,
    id: ObjectId,
) -> Result<Result<Index, Error>, Error> {
    let name = ObjectName::Index(id);
    let chunk_size = repository.config().chunk_size();
    let index = files::read_file(repository.storage(), &name, MAX_INDEX_LEN).and_then(|file| {
        Index::parse(&file, repository.id(), id, chunk_size)
            .map_err(|error| files::parse_error(repository, (name, FileKind::Index), &file, error))
    });
    match index {
        Ok(index) => Ok(Ok(index)),
        Err(error @ Error::Unsupported { .. }) => Err(error),
        Err(error) => blame_file(repository, error).map(Err),
    }
}

impl<'r> BlobReader<'r> {
    /// Takes no lock.
    pub(crate) fn load(repository: &'r Repository) -> Result<Self, Error> {
        let ids = files::list_files(repository.storage(), ObjectKind::Index)?;
        let ids: Vec<_> = ids.into_iter().map(|(id, _)| id).collect();
        let mut damaged = Vec::new();
        let index = MemIndex::load(&ids, |id| {
            let file = ObjectName::Index(id);
            let index = read_index(repository, id)?;
            Ok(index
                .map_err(|error| damaged.push(DamagedIndex { file, error }))
                .ok())
        })?;
        // Others may have been superseded since.
        let names = index.damaged().iter().copied().map(ObjectName::Index);
        let names: HashSet<_> = names.collect();
        damaged.retain(|index| names.contains(&index.file));
        Ok(Self {
            repository,
            index,
            damaged,
            lock: None,
        })
    }

    /// Also checks which packs exist and which ones the tombstones list, so that the index knows
    /// what a backup can rely on. Returns the tombstones that cannot be used too.
    pub(crate) fn load_for_writing(
        repository: &'r Repository,
    ) -> Result<(Self, Vec<UnusableTombstone>), Error> {
        let mut reader = Self::load(repository)?;
        // After the index files, so that every pack they list was already published.
        let packs = files::list_files(repository.storage(), ObjectKind::Pack)?;
        reader.index.confirm_packs(packs);
        let tombstones = Tombstones::read(repository)?;
        reader.index.retire_packs(&tombstones.retired);
        // An empty directory in place of the repository would have no tombstones.
        repository.expect_present()?;
        Ok((reader, tombstones.unusable))
    }

    /// Fails with [`Error::Storage`] if the lock may have been lost, for example because the
    /// server closed the connection. Then somebody can remove what this reader needs. The lock is
    /// never taken again.
    ///
    /// Always succeeds where a reader needs no lock, as on a read-only file system.
    pub fn check_lock(&self) -> Result<(), Error> {
        let Some(lock) = &self.lock else {
            return Ok(());
        };
        // A check changes nothing that a panic could leave half done.
        let lock = lock.lock().unwrap_or_else(PoisonError::into_inner);
        lock.check()
            .map_err(|source| Error::storage(StorageOp::ConfirmLock, source))
    }

    /// Index files that were left out and that no other index supersedes. Blobs that only they
    /// list cannot be found until [`Repository::rebuild_index`] was called.
    pub fn damaged_indexes(&self) -> &[DamagedIndex] {
        &self.damaged
    }

    /// Returns the content of a blob after checking that it has this id.
    ///
    /// If one copy of the blob is unusable, others are tried. Without any, the error names the
    /// pack of the first copy.
    pub fn read_blob(&self, id: &BlobId) -> Result<Vec<u8>, Error> {
        self.first_usable(id, |location| self.read_copy(location))
            .map_err(|error| check_still_there(self.repository, error))
    }

    /// The copy of a blob that [`read_blob`](Self::read_blob) tries first.
    pub fn first_copy(&self, id: &BlobId) -> Result<BlobLocation, Error> {
        let copy = self.index.locations(id).next();
        copy.ok_or_else(|| self.not_indexed(id))
    }

    /// Opens a pack to read several blobs at once.
    pub fn open_pack(&self, id: ObjectId) -> Result<PackReader, Error> {
        let name = ObjectName::Pack(id);
        let file = files::open_file(self.repository.storage(), &name)?;
        Ok(PackReader { name, file })
    }

    pub(crate) fn read_copy(&self, location: &BlobLocation) -> Result<Vec<u8>, Error> {
        let name = ObjectName::Pack(location.pack);
        let mut pack = files::open_file(self.repository.storage(), &name)?;
        read_record(self.repository, pack.as_mut(), location)
    }

    /// Checks that a blob of this type is in a pack that exists with the right length and that no
    /// tombstone lists. For a reader that was not [loaded for writing](Self::load_for_writing),
    /// neither is known.
    pub(crate) fn expect_stored(&self, id: &BlobId, blob_type: BlobType) -> Result<(), Error> {
        self.first_usable(id, |location| self.check_copy(location, blob_type))
            .map_err(|error| check_still_there(self.repository, error))
    }

    fn check_copy(&self, location: &BlobLocation, blob_type: BlobType) -> Result<(), Error> {
        let info = &location.entry.info;
        if info.blob_type != blob_type {
            return Err(missing_blob(&info.id));
        }
        // Only asks the storage if the index says that something is wrong.
        if self.index.is_stored(&info.id) {
            return Ok(());
        }
        if location.is_retired {
            return Err(missing_blob(&info.id));
        }
        self.expect_pack(location)
    }

    /// Asks the storage whether the pack of a copy exists with the right length.
    pub(crate) fn expect_pack(&self, location: &BlobLocation) -> Result<(), Error> {
        expect_pack(self.repository, location.pack, location.pack_len)
    }

    /// The first success of `try_copy` for a copy of the blob, or else its first error.
    pub(crate) fn first_usable<T>(
        &self,
        id: &BlobId,
        try_copy: impl Fn(&BlobLocation) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut first_error = None;
        for location in self.index.locations(id) {
            match try_copy(&location) {
                Ok(value) => return Ok(value),
                Err(error) => first_error = first_error.or(Some(error)),
            }
        }
        Err(first_error.unwrap_or_else(|| self.not_indexed(id)))
    }

    fn not_indexed(&self, id: &BlobId) -> Error {
        match &self.damaged[..] {
            [] => missing_blob(id),
            [index, ..] => Error::Corrupt {
                object: index.file,
                detail: "index is unreadable and may have listed the blob",
            },
        }
    }
}

pub(crate) fn missing_blob(id: &BlobId) -> Error {
    Error::Missing {
        object: MissingObject::Blob(*id),
    }
}
