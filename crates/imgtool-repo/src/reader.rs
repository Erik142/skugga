//! Reading and verifying blobs.

use std::io::ErrorKind;

use imgtool_format::blob::{BlobId, BlobType};
use imgtool_format::header::ObjectId;
use imgtool_format::index::{Index, MAX_INDEX_LEN};

use crate::error::{Error, MissingObject, StorageOp};
use crate::mem_index::{BlobLocation, MemIndex};
use crate::repository::{Repository, files};
use crate::storage::{ObjectKind, ObjectName};

/// Reads blobs of a repository as it was when the reader was created.
#[derive(Debug)]
pub struct BlobReader<'r> {
    pub(crate) repository: &'r Repository,
    pub(crate) index: MemIndex,
}

impl Repository {
    /// Loads the index, which needs up to 64 bytes of memory per stored blob.
    pub fn reader(&self) -> Result<BlobReader<'_>, Error> {
        let ids = files::list_files(self.storage(), ObjectKind::Index)?;
        let ids: Vec<_> = ids.into_iter().map(|(id, _)| id).collect();
        let index = MemIndex::load(&ids, |id| read_index(self, id))?;
        Ok(BlobReader {
            repository: self,
            index,
        })
    }
}

/// Returns `None` for a damaged file, because other files may list the same blobs.
fn read_index(repository: &Repository, id: ObjectId) -> Result<Option<Index>, Error> {
    let name = ObjectName::Index(id);
    let chunk_size = repository.config().chunk_size();
    let index = files::read_file(repository.storage(), &name, MAX_INDEX_LEN).and_then(|file| {
        Index::parse(&file, repository.id(), id, chunk_size)
            .map_err(|error| Error::format(name, error))
    });
    match index {
        Ok(index) => Ok(Some(index)),
        Err(Error::Corrupt { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

impl<'r> BlobReader<'r> {
    /// Also checks which packs exist, so that the index knows what a backup can rely on.
    pub(crate) fn load_for_writing(repository: &'r Repository) -> Result<Self, Error> {
        let mut reader = repository.reader()?;
        // After the index files, so that every pack they list was already published.
        let packs = files::list_files(repository.storage(), ObjectKind::Pack)?;
        reader.index.confirm_packs(packs);
        Ok(reader)
    }

    /// Returns the content of a blob after checking that it has this id.
    ///
    /// If one copy of the blob is unusable, others are tried. Without any, the error names the
    /// pack of the first copy.
    pub fn read_blob(&self, id: &BlobId) -> Result<Vec<u8>, Error> {
        self.first_usable(id, |location| self.read_copy(location))
    }

    fn read_copy(&self, location: &BlobLocation) -> Result<Vec<u8>, Error> {
        let name = ObjectName::Pack(location.pack);
        let entry = &location.entry;
        let mut pack = files::open_file(self.repository.storage(), &name)?;
        // The index only accepts lengths within the limits, at most a few MiB.
        let mut record = vec![0; entry.info.record_len() as usize];
        pack.read_exact_at(entry.offset.into(), &mut record)
            .map_err(|source| match source.kind() {
                ErrorKind::UnexpectedEof => Error::Corrupt {
                    object: name,
                    detail: "pack is too short",
                },
                _ => Error::storage(StorageOp::Read, source),
            })?;
        entry
            .decode_blob(&record, self.repository.config().chunk_size())
            .map_err(|error| Error::format(name, error))
    }

    /// Checks that a blob of this type is in a pack that exists with the right length.
    pub(crate) fn expect_stored(&self, id: &BlobId, blob_type: BlobType) -> Result<(), Error> {
        self.first_usable(id, |location| self.check_copy(location, blob_type))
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
        let name = ObjectName::Pack(location.pack);
        match self.repository.storage().len(&name) {
            Ok(len) if Some(len) == location.pack_len => Ok(()),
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

    /// The first success of `try_copy` for a copy of the blob, or else its first error.
    fn first_usable<T>(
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
        match self.index.damaged() {
            [] => missing_blob(id),
            [index, ..] => Error::Corrupt {
                object: ObjectName::Index(*index),
                detail: "index is unreadable and may have listed the blob",
            },
        }
    }
}

fn missing_blob(id: &BlobId) -> Error {
    Error::Missing {
        object: MissingObject::Blob(*id),
    }
}
