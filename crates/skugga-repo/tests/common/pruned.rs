//! Pruning repositories, and making tombstones old enough for it.

use std::fs::{self, File};
use std::path::Path;
use std::time::Duration;

use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::Interrupted;
use skugga_repo::prune::PruneReport;
use skugga_repo::storage::{ObjectKind, ObjectName};
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use super::fixture::{
    back_up, back_up_without_reuse, copies_of, create, damage_copy, data_id, files, names,
    noise_chunks, pack_files, read_chunks,
};
use super::tombstoned::{path, write_tombstone};
use super::verified::open_logged;

pub const HOUR: Duration = Duration::from_secs(3600);
pub const GRACE: Duration = Duration::from_secs(72 * 3600);

pub fn prune(repository: &Repository) -> Result<PruneReport, Error> {
    repository.prune(&CancelToken::default())
}

pub fn prune_reporting(repository: &Repository) -> Result<PruneReport, Interrupted<PruneReport>> {
    repository.prune_reporting(&CancelToken::default())
}

/// Sets back the time of a file.
pub fn age(root: &Path, name: ObjectName, by: Duration) {
    let path = path(root, name);
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(modified - by).unwrap();
}

/// Makes all tombstones old enough.
pub fn age_tombstones(root: &Path) {
    for name in names(root, ObjectKind::Tombstone) {
        age(root, name, GRACE);
    }
}

/// The ids of all pack files, in ascending order.
pub fn pack_ids(root: &Path) -> Vec<ObjectId> {
    let ids = names(root, ObjectKind::Pack).into_iter().map(|name| {
        let ObjectName::Pack(id) = name else {
            unreachable!()
        };
        id
    });
    let mut ids: Vec<_> = ids.collect();
    ids.sort();
    ids
}

/// The packs with a copy of the noise chunk of this seed, in ascending order.
pub fn packs_of_chunk(root: &Path, seed: u64) -> Vec<ObjectId> {
    let id = data_id(&noise_chunks(seed..seed + 1)[0]);
    let files = pack_files(root).into_iter();
    let with_copy = files.filter(|(_, _, entries)| entries.iter().any(|it| it.info.id == id));
    let ids = with_copy.map(|(name, ..)| match name {
        ObjectName::Pack(id) => id,
        other => panic!("{other}"),
    });
    let mut ids: Vec<_> = ids.collect();
    ids.sort();
    ids
}

/// Copies a repository with the times of its files.
pub fn copy_repository(root: &Path) -> TempDir {
    let copy = tempfile::tempdir().unwrap();
    copy_directory(root, copy.path());
    copy
}

fn copy_directory(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        let metadata = entry.metadata().unwrap();
        if metadata.is_dir() {
            fs::create_dir(&target).unwrap();
            copy_directory(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
            let file = File::options().write(true).open(target).unwrap();
            file.set_modified(metadata.modified().unwrap()).unwrap();
        }
    }
}

/// A repository with one blob in each pack, whose chunks 0 to 2 and their map are stored twice. A
/// tombstone that is old enough lists the packs of the first backup.
pub struct Duplicated {
    pub dir: TempDir,
    pub backups: [ObjectId; 2],
    /// The packs of each backup, in ascending order.
    pub packs: [Vec<ObjectId>; 2],
}

impl Duplicated {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        let first = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
        let retired = pack_ids(dir.path());
        let second = back_up_without_reuse(&repository, dir.path(), &noise_chunks(0..3));
        let mut others = pack_ids(dir.path());
        others.retain(|pack| !retired.contains(pack));
        write_tombstone(dir.path(), &repository, retired.clone());
        age_tombstones(dir.path());
        Self {
            dir,
            backups: [first, second],
            packs: [retired, others],
        }
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// The pack of a backup with this chunk.
    pub fn pack_of(&self, backup: usize, seed: u64) -> ObjectId {
        let packs = packs_of_chunk(self.root(), seed).into_iter();
        let mut packs = packs.filter(|pack| self.packs[backup].contains(pack));
        packs.next().unwrap()
    }

    /// Damages the copy of a chunk that belongs to a backup.
    pub fn damage(&self, backup: usize, seed: u64) {
        let pack = ObjectName::Pack(self.pack_of(backup, seed));
        let copies = copies_of(self.root(), data_id(&noise_chunks(seed..seed + 1)[0]));
        let copy = copies.iter().find(|(name, _)| *name == pack).unwrap();
        damage_copy(self.root(), copy);
    }

    pub fn assert_readable(&self) {
        let repository = Repository::open(self.root()).unwrap();
        for backup in &self.backups {
            assert!(read_chunks(&repository, backup).unwrap() == noise_chunks(0..3));
        }
    }
}

/// Prunes with tombstones that are old enough until that changes no file. Returns how often it
/// changed something.
pub fn prune_until_quiet(root: &Path) -> usize {
    let (repository, _) = open_logged(root);
    for changes in 0..8 {
        let before = files(root);
        age_tombstones(root);
        prune(&repository).unwrap();
        if files(root) == before {
            return changes;
        }
    }
    panic!("prune does not come to an end");
}
