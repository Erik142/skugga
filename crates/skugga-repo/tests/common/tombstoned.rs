//! Repositories with tombstones, and marking damaged packs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use skugga_format::blob::BlobId;
use skugga_format::header::ObjectId;
use skugga_format::tombstone::Tombstone;
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::Interrupted;
use skugga_repo::storage::{ObjectKind, ObjectName};
use skugga_repo::verify::RetireReport;
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use super::fixture::{
    back_up, copies_of, create, damage_copy, data_id, files, flip, names, noise_chunks, write_file,
};

pub const TOMBSTONE_ID: ObjectId = ObjectId::from_bytes([7; 16]);
pub const TOMBSTONE: ObjectName = ObjectName::Tombstone(TOMBSTONE_ID);

pub fn retire(repository: &Repository) -> Result<RetireReport, Error> {
    repository.retire_damaged(&CancelToken::default())
}

pub fn retire_reporting(
    repository: &Repository,
) -> Result<RetireReport, Interrupted<RetireReport>> {
    repository.retire_damaged_reporting(&CancelToken::default())
}

/// The pack with the only copy of a blob.
pub fn pack_of(root: &Path, id: BlobId) -> ObjectId {
    let copies = copies_of(root, id);
    let [(ObjectName::Pack(pack), _)] = copies[..] else {
        panic!("{copies:?}");
    };
    pack
}

/// Damages the first copy of a blob.
pub fn damage(root: &Path, id: BlobId) {
    damage_copy(root, &copies_of(root, id)[0]);
}

pub fn path(root: &Path, name: ObjectName) -> PathBuf {
    root.join(name.to_string())
}

pub fn write_tombstone(root: &Path, repository: &Repository, packs: Vec<ObjectId>) {
    let tombstone = Tombstone::new(repository.id(), TOMBSTONE_ID, packs).unwrap();
    write_file(root, TOMBSTONE, &tombstone.encode());
}

/// The packs that each usable tombstone lists.
pub fn tombstones(root: &Path, repository: &Repository) -> Vec<Vec<ObjectId>> {
    let files = names(root, ObjectKind::Tombstone).into_iter();
    let packs = files.filter_map(|name| {
        let ObjectName::Tombstone(id) = name else {
            unreachable!()
        };
        let file = fs::read(path(root, name)).unwrap();
        let tombstone = Tombstone::parse(&file, repository.id(), id).ok()?;
        Some(tombstone.packs().to_vec())
    });
    packs.collect()
}

/// What is not a tombstone.
pub fn others(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = files(root);
    files.retain(|path, _| !path.starts_with(root.join("tombstones")));
    files
}

/// A repository with one blob in each pack, a damaged chunk and a damaged tombstone.
pub struct Damaged {
    dir: TempDir,
    pub pack: ObjectId,
}

impl Damaged {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, 0);
        let chunks = noise_chunks(0..3);
        back_up(&repository, "", &chunks).unwrap();
        damage(root, data_id(&chunks[1]));
        let pack = pack_of(root, data_id(&chunks[1]));
        write_tombstone(root, &repository, vec![pack]);
        flip(root, TOMBSTONE, 70);
        Self { dir, pack }
    }

    /// Faster than another one.
    pub fn copy(&self) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (path, bytes) in files(self.root()) {
            let path = dir.path().join(path.strip_prefix(self.root()).unwrap());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let pack = self.pack;
        Self { dir, pack }
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn open(&self) -> Repository {
        Repository::open(self.root()).unwrap()
    }
}
