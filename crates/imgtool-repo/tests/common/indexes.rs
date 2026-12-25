//! Index files of a repository directory, without the code under test.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_format::index::{Index, IndexedPack};
use imgtool_repo::Repository;
use imgtool_repo::storage::{ObjectKind, ObjectName};

use super::fixture::{chunk_size, names, pack_files, write_file};
use super::pruned::pack_ids;
use super::tombstoned::path;

/// All index files. A damaged one is `None`.
pub fn indexes(root: &Path, repository: &Repository) -> BTreeMap<ObjectId, Option<Index>> {
    let files = names(root, ObjectKind::Index).into_iter();
    let indexes = files.map(|name| {
        let ObjectName::Index(id) = name else {
            unreachable!()
        };
        let file = fs::read(path(root, name)).unwrap();
        (
            id,
            Index::parse(&file, repository.id(), id, chunk_size()).ok(),
        )
    });
    indexes.collect()
}

/// The files that no readable one supersedes.
pub fn indexes_in_force(root: &Path, repository: &Repository) -> BTreeMap<ObjectId, Option<Index>> {
    let mut indexes = indexes(root, repository);
    let readable = indexes.values().flatten();
    let superseded: BTreeSet<_> = readable.flat_map(|it| it.superseded().to_vec()).collect();
    indexes.retain(|id, _| !superseded.contains(id));
    indexes
}

/// The ids of all packs that index files in force list, in ascending order, with repetitions.
pub fn listed_packs(root: &Path, repository: &Repository) -> Vec<ObjectId> {
    let indexes = indexes_in_force(root, repository).into_values();
    let packs = indexes.flat_map(|index| index.unwrap().packs().to_vec());
    let mut ids: Vec<_> = packs.map(|pack| pack.id()).collect();
    ids.sort();
    ids
}

/// Checks that nothing is left over: each file that is not needed is gone, and each pack is
/// listed.
pub fn assert_tidy(root: &Path, repository: &Repository) {
    assert_eq!(names(root, ObjectKind::Tombstone), []);
    assert_eq!(names(root, ObjectKind::Tmp), []);
    let all = indexes(root, repository);
    assert!(all == indexes_in_force(root, repository));
    let mut listed = listed_packs(root, repository);
    listed.dedup();
    assert_eq!(listed, pack_ids(root));
}

/// The packs that exist, as an index lists them.
pub fn existing_packs(root: &Path) -> Vec<IndexedPack> {
    let packs = pack_files(root).into_iter().map(|(name, _, entries)| {
        let ObjectName::Pack(id) = name else {
            unreachable!()
        };
        IndexedPack::new(id, entries, chunk_size()).unwrap()
    });
    packs.collect()
}

/// Writes an index file whose id consists of a repeated byte.
pub fn write_index(
    root: &Path,
    repository: &Repository,
    (id, superseded): (u8, &[u8]),
    packs: Vec<IndexedPack>,
) {
    let id_of = |byte| ObjectId::from_bytes([byte; 16]);
    let superseded = superseded.iter().copied().map(id_of).collect();
    let index = Index::new(repository.id(), id_of(id), superseded, packs).unwrap();
    write_file(root, ObjectName::Index(id_of(id)), &index.encode());
}
