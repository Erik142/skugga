//! Reading and writing tombstones, which list packs that are about to be deleted.

use std::collections::HashSet;

use imgtool_format::header::{FileKind, ObjectId};
use imgtool_format::tombstone::{MAX_TOMBSTONE_LEN, Tombstone};

use crate::error::Error;
use crate::reader::blame_file;
use crate::removal::WriterLock;
use crate::repository::{Repository, files, random_id};
use crate::storage::{ObjectKind, ObjectName};
use crate::versions::expect_known;

/// How many packs are listed in one file. The format allows almost twice as many.
const MAX_PACKS: usize = 1 << 19;

/// A tombstone file and its content. The error is [`Error::Corrupt`] if the file is damaged.
/// Otherwise the file may well be intact: a newer version wrote it, or it could not be read.
pub(crate) type TombstoneFile = (ObjectName, Result<Tombstone, Error>);

/// A tombstone that cannot be used, so that it is not known which packs it lists.
#[derive(Debug)]
pub struct UnusableTombstone {
    pub file: ObjectName,
    /// [`Error::Corrupt`], or the reason why the file could not be read.
    pub error: Error,
}

/// What a writer has to know about all tombstones.
#[derive(Debug, Default)]
pub(crate) struct Tombstones {
    /// The packs that a usable one lists.
    pub(crate) retired: HashSet<ObjectId>,
    pub(crate) usable: Vec<(ObjectName, Tombstone)>,
    pub(crate) unusable: Vec<UnusableTombstone>,
}

impl Tombstones {
    /// Fails with [`Error::Unsupported`] if a newer version wrote one, because ignoring it could
    /// hide what it means.
    pub(crate) fn read(repository: &Repository) -> Result<Self, Error> {
        let mut tombstones = Self::default();
        for (file, tombstone) in read_tombstones(repository)? {
            match tombstone {
                Ok(tombstone) => tombstones.usable.push((file, tombstone)),
                Err(error @ Error::Unsupported { .. }) => return Err(error),
                Err(error) => tombstones.unusable.push(UnusableTombstone { file, error }),
            }
        }
        let packs = tombstones.usable.iter().flat_map(|(_, it)| it.packs());
        tombstones.retired = packs.copied().collect();
        Ok(tombstones)
    }

    /// For those who delete files, see [`expect_known`].
    pub(crate) fn expect_known_versions(&self) -> Result<(), Error> {
        let mut usable = self.usable.iter();
        usable.try_for_each(|(_, it)| expect_known(it.minor_version()))
    }
}

/// Lists these packs in new tombstones, and makes them durable. Each pack may be given once.
pub(crate) fn publish_tombstones(
    repository: &Repository,
    writer: &mut WriterLock,
    packs: &[ObjectId],
) -> Result<(), Error> {
    let storage = repository.storage();
    let mut names = Vec::new();
    for packs in packs.chunks(MAX_PACKS) {
        let id = random_id()?;
        let name = ObjectName::Tombstone(id);
        let tombstone = Tombstone::new(repository.id(), id, packs.to_vec())
            .map_err(|error| Error::format(name, error))?;
        // The lock says nothing about the path, and much time may have passed.
        repository.expect_present()?;
        writer.confirm()?;
        files::publish_file(storage, &id, &name, &tombstone.encode())?;
        files::sync_published(storage, &name)?;
        names.push(name);
    }
    if names.is_empty() {
        return Ok(());
    }
    files::sync_names(storage, &names)
}

/// Reads all tombstones. Fails only if the whole storage did.
pub(crate) fn read_tombstones(repository: &Repository) -> Result<Vec<TombstoneFile>, Error> {
    let storage = repository.storage();
    let mut tombstones = Vec::new();
    for (id, _) in files::list_files(storage, ObjectKind::Tombstone)? {
        let name = ObjectName::Tombstone(id);
        let tombstone = match read_tombstone(repository, id) {
            Ok(tombstone) => Ok(tombstone),
            Err(error) => Err(blame_file(repository, error)?),
        };
        // Somebody who holds the writer lock deleted it after it was listed.
        if matches!(tombstone, Err(Error::Missing { .. })) {
            continue;
        }
        tombstones.push((name, tombstone));
    }
    // One that a link leads to may be all that marks a bad pack.
    let others = files::list_irregular(storage, ObjectKind::Tombstone)?.into_iter();
    tombstones.extend(others.map(|name| (name, Err(files::not_regular()))));
    Ok(tombstones)
}

fn read_tombstone(repository: &Repository, id: ObjectId) -> Result<Tombstone, Error> {
    let name = ObjectName::Tombstone(id);
    let file = files::read_file(repository.storage(), &name, MAX_TOMBSTONE_LEN)?;
    Tombstone::parse(&file, repository.id(), id)
        .map_err(|error| files::parse_error(repository, (name, FileKind::Tombstone), &file, error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn most_packs_for_one_file_fit_into_it() {
        let id = |number: usize| ObjectId::from_bytes((number as u128).to_le_bytes());
        let packs = (0..MAX_PACKS).map(id).collect();
        assert!(Tombstone::new(id(1), id(2), packs).is_ok());
    }
}
