//! Reading and publishing whole files, with errors that name the file.

use std::io::{self, ErrorKind};

use skugga_format::FormatError;
use skugga_format::header::{FileKind, ObjectId, parse_sealed};

use crate::error::{Error, MissingObject, StorageOp};
use crate::repository::Repository;
use crate::storage::{ObjectKind, ObjectName, ReadFile, Storage, TmpFile};

pub(crate) fn open_file(
    storage: &dyn Storage,
    name: &ObjectName,
) -> Result<Box<dyn ReadFile>, Error> {
    storage
        .open_read(name)
        .map_err(|source| match source.kind() {
            ErrorKind::NotFound => Error::Missing {
                object: MissingObject::File(*name),
            },
            _ => Error::storage(StorageOp::OpenRead, source),
        })
}

/// Reads a file that the format limits to `max_len` bytes.
pub(crate) fn read_file(
    storage: &dyn Storage,
    name: &ObjectName,
    max_len: usize,
) -> Result<Vec<u8>, Error> {
    let mut file = open_file(storage, name)?;
    let size = file
        .size()
        .map_err(|source| Error::storage(StorageOp::Len, source))?;
    let len = usize::try_from(size)
        .ok()
        .filter(|&len| len <= max_len)
        .ok_or(Error::Corrupt {
            object: *name,
            detail: "file is larger than the limit",
        })?;
    let mut bytes = vec![0; len];
    file.read_exact_at(0, &mut bytes)
        .map_err(|source| Error::storage(StorageOp::Read, source))?;
    Ok(bytes)
}

/// The ids and lengths of all files of one kind.
pub(crate) fn list_files(
    storage: &dyn Storage,
    kind: ObjectKind,
) -> Result<Vec<(ObjectId, u64)>, Error> {
    let files = storage
        .list(kind)
        .map_err(|source| Error::storage(StorageOp::List, source))?;
    let with_id = files.into_iter().filter_map(|file| match file.name {
        ObjectName::Config => None,
        ObjectName::Pack(id)
        | ObjectName::Index(id)
        | ObjectName::Manifest(id)
        | ObjectName::Tombstone(id)
        | ObjectName::Tmp(id) => Some((id, file.len)),
    });
    Ok(with_id.collect())
}

/// See [`Storage::list_irregular`].
pub(crate) fn list_irregular(
    storage: &dyn Storage,
    kind: ObjectKind,
) -> Result<Vec<ObjectName>, Error> {
    storage
        .list_irregular(kind)
        .map_err(|source| Error::storage(StorageOp::List, source))
}

/// The error for what [`list_irregular`] finds. It may stand for an intact file.
pub(crate) fn not_regular() -> Error {
    let detail = "not a regular file, but a link or a directory";
    let source = io::Error::new(ErrorKind::InvalidData, detail);
    Error::storage(StorageOp::OpenRead, source)
}

/// What an error from parsing a file means. If its checksum is right and its header names another
/// repository, the file is not damaged, because somebody else may need it.
pub(crate) fn parse_error(
    repository: &Repository,
    (object, kind): (ObjectName, FileKind),
    file: &[u8],
    error: FormatError,
) -> Error {
    let is_corrupt = matches!(error, FormatError::Corrupt { .. });
    // The caller has limited the length already.
    let intact = is_corrupt.then(|| parse_sealed(file, kind, usize::MAX).ok());
    if let Some((header, _)) = intact.flatten()
        && header.repository_id != repository.id()
    {
        return Error::Foreign { object };
    }
    Error::format(object, error)
}

pub(crate) fn create_tmp(storage: &dyn Storage, id: &ObjectId) -> Result<Box<dyn TmpFile>, Error> {
    storage
        .create_tmp(id)
        .map_err(|source| Error::storage(StorageOp::CreateTmp, source))
}

pub(crate) fn write(file: &mut dyn TmpFile, bytes: &[u8]) -> Result<(), Error> {
    file.write_all(bytes)
        .map_err(|source| Error::storage(StorageOp::Write, source))
}

/// Flushes and closes the unpublished file `id` and gives it its final name.
pub(crate) fn publish_tmp(
    storage: &dyn Storage,
    mut file: Box<dyn TmpFile>,
    id: &ObjectId,
    name: &ObjectName,
) -> Result<(), Error> {
    file.sync()
        .map_err(|source| Error::storage(StorageOp::Flush, source))?;
    drop(file);
    storage
        .publish(id, name)
        .map_err(|source| Error::storage(StorageOp::Publish, source))
}

/// See [`Storage::sync_published`].
pub(crate) fn sync_published(storage: &dyn Storage, name: &ObjectName) -> Result<(), Error> {
    storage
        .sync_published(name)
        .map_err(|source| Error::storage(StorageOp::Flush, source))
}

/// See [`Storage::sync_names`].
pub(crate) fn sync_names(storage: &dyn Storage, names: &[ObjectName]) -> Result<(), Error> {
    storage
        .sync_names(names)
        .map_err(|source| Error::storage(StorageOp::Flush, source))
}

/// Makes the names of these manifests, index files and packs durable, whoever published them. A
/// backup does that for its manifest only, so without this, a crash could take away what it needs
/// after another backup was deleted.
pub(crate) fn sync_backups(
    storage: &dyn Storage,
    manifests: impl Iterator<Item = ObjectId>,
    indexes: impl Iterator<Item = ObjectId>,
    packs: impl Iterator<Item = ObjectId>,
) -> Result<(), Error> {
    let names = manifests.map(ObjectName::Manifest);
    let names = names.chain(indexes.map(ObjectName::Index));
    let names: Vec<_> = names.chain(packs.map(ObjectName::Pack)).collect();
    sync_names(storage, &names)
}

/// Makes the names of all index files and packs durable.
pub(crate) fn sync_stored(storage: &dyn Storage) -> Result<(), Error> {
    let ids = |kind| list_files(storage, kind).map(|files| files.into_iter().map(|(id, _)| id));
    let indexes = ids(ObjectKind::Index)?;
    let packs = ids(ObjectKind::Pack)?;
    sync_backups(storage, std::iter::empty(), indexes, packs)
}

/// Writes and publishes a complete file. The caller holds the writer lock.
pub(crate) fn publish_file(
    storage: &dyn Storage,
    id: &ObjectId,
    name: &ObjectName,
    content: &[u8],
) -> Result<(), Error> {
    let mut file = create_tmp(storage, id)?;
    write(file.as_mut(), content)?;
    publish_tmp(storage, file, id, name)
}
