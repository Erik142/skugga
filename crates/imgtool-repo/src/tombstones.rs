//! Reading tombstones, which list packs that are about to be deleted.

use imgtool_format::tombstone::{MAX_TOMBSTONE_LEN, Tombstone};

use crate::error::Error;
use crate::reader::blame_file;
use crate::repository::{Repository, files};
use crate::storage::{ObjectKind, ObjectName};

/// A tombstone file and its content. The error is [`Error::Corrupt`] if the file is damaged.
/// Otherwise the file may well be intact: a newer version wrote it, or it could not be read.
pub(crate) type TombstoneFile = (ObjectName, Result<Tombstone, Error>);

/// Reads all tombstones. Fails only if the whole storage did.
pub(crate) fn read_tombstones(repository: &Repository) -> Result<Vec<TombstoneFile>, Error> {
    let storage = repository.storage();
    let mut tombstones = Vec::new();
    for (id, _) in files::list_files(storage, ObjectKind::Tombstone)? {
        let name = ObjectName::Tombstone(id);
        let tombstone = files::read_file(storage, &name, MAX_TOMBSTONE_LEN).and_then(|file| {
            Tombstone::parse(&file, repository.id(), id).map_err(|error| Error::format(name, error))
        });
        let tombstone = match tombstone {
            Ok(tombstone) => Ok(tombstone),
            Err(error) => Err(blame_file(repository, error)?),
        };
        tombstones.push((name, tombstone));
    }
    Ok(tombstones)
}
