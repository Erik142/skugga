//! A repository in which a single prune does everything that it can do.

use std::fs;
use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_format::index::IndexedPack;
use imgtool_format::tombstone::Tombstone;
use imgtool_repo::Repository;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use tempfile::TempDir;

use super::fixture::{
    CHUNK_SIZE, back_up, back_up_without_reuse, backup_ids, chunk_size, copies_of, create,
    damage_copy, data_id, flip, map_ids, names, noise_chunks, read_chunks, write_file,
};
use super::indexes::{assert_tidy, existing_packs, write_index};
use super::pruned::{age_tombstones, copy_repository, packs_of_chunk, prune_until_quiet};
use super::tombstoned::pack_of;
use super::verified::{open_logged, sorted, verify};

/// Two chunks to a pack.
const PACK_SIZE: u32 = 2 * CHUNK_SIZE;

pub const fn id_of(byte: u8) -> ObjectId {
    ObjectId::from_bytes([byte; 16])
}

/// A backup and its chunks.
pub type Recorded = (ObjectId, Vec<Vec<u8>>);

pub struct Everything {
    template: TempDir,
    backups: Vec<Recorded>,
    pub expected: Expected,
}

/// What the first prune does. The packs are in ascending order.
#[derive(Default)]
pub struct Expected {
    /// Dead, with an old tombstone.
    pub deleted: Vec<ObjectId>,
    /// One is mostly dead, one has a tombstone, one a bad copy, and one a tombstone and the
    /// intact copy that replaces the bad one.
    pub repacked: Vec<ObjectId>,
    /// Dead or repacked, without a tombstone. One has only a duplicate.
    pub retired: Vec<ObjectId>,
    /// Superseded before, one of them directly and one by the other.
    pub superseded_indexes: Vec<ObjectName>,
    /// One of a pack that was gone before, and one for the deleted packs.
    pub used_up_tombstones: Vec<ObjectName>,
}

struct Builder<'a> {
    root: &'a Path,
    repository: Repository,
    backups: Vec<Recorded>,
    forgotten: Vec<ObjectId>,
    expected: Expected,
}

impl Builder<'_> {
    fn keep(&mut self, chunks: Vec<Vec<u8>>) {
        let id = back_up(&self.repository, "", &chunks).unwrap();
        self.backups.push((id, chunks));
    }

    fn keep_without_reuse(&mut self, chunks: Vec<Vec<u8>>) {
        let id = back_up_without_reuse(&self.repository, self.root, &chunks);
        self.backups.push((id, chunks));
    }

    /// Returns the pack of the map.
    fn forget_later(&mut self, chunks: &[Vec<u8>]) -> ObjectId {
        let id = back_up(&self.repository, "", chunks).unwrap();
        self.forgotten.push(id);
        pack_of(self.root, map_ids(&self.repository, &id)[0])
    }

    /// The only pack with this chunk.
    fn pack(&self, seed: u64) -> ObjectId {
        let [pack] = packs_of_chunk(self.root, seed)[..] else {
            panic!("chunk {seed}")
        };
        pack
    }

    fn write_tombstone(&self, id: u8, packs: &[ObjectId]) -> ObjectName {
        let tombstone = Tombstone::new(self.repository.id(), id_of(id), packs.to_vec()).unwrap();
        let name = ObjectName::Tombstone(id_of(id));
        write_file(self.root, name, &tombstone.encode());
        name
    }

    fn add_dead_packs(&mut self) {
        let map = self.forget_later(&noise_chunks(0..4));
        let deleted = sorted(vec![self.pack(0), self.pack(2), map]);
        let used_up = [
            self.write_tombstone(1, &deleted),
            self.write_tombstone(2, &[id_of(0xee)]),
        ];
        self.expected.used_up_tombstones.extend(used_up);
        self.expected.deleted = deleted;
        let map = self.forget_later(&noise_chunks(40..42));
        self.expected.retired.extend([self.pack(40), map]);
    }

    /// Of the first pack, one byte more than half is dead. The second one has a tombstone.
    fn add_packs_to_empty(&mut self) {
        let tiny = vec![vec![1]];
        let map = self.forget_later(&[tiny, noise_chunks(30..32)].concat());
        self.keep([noise_chunks(4..8), noise_chunks(31..32)].concat());
        let (mostly_dead, retired) = (self.pack(31), self.pack(4));
        self.write_tombstone(3, &[retired]);
        self.expected.repacked.extend([mostly_dead, retired]);
        self.expected.retired.extend([mostly_dead, map]);
    }

    /// Two copies are intact. Of two others, one is bad and the other has a tombstone.
    fn add_duplicates(&mut self) {
        self.keep_without_reuse(noise_chunks(6..8));
        self.expected.retired.push(packs_of_chunk(self.root, 6)[1]);
        self.keep(noise_chunks(50..53));
        let intact = self.pack(50);
        self.keep_without_reuse(noise_chunks(50..52));
        self.write_tombstone(4, &[intact]);
        let copies = copies_of(self.root, data_id(&noise_chunks(50..51)[0]));
        let mut others = copies
            .iter()
            .filter(|(pack, _)| *pack != ObjectName::Pack(intact));
        let copy = others.next().unwrap();
        damage_copy(self.root, copy);
        let ObjectName::Pack(bad) = copy.0 else {
            panic!("{}", copy.0)
        };
        self.expected.repacked.extend([intact, bad]);
        self.expected.retired.push(bad);
    }

    /// The last one supersedes the one before, which supersedes a damaged one. It replaces those
    /// of the sessions, so that nothing else lists the packs: losing it must be noticed.
    fn add_superseded_indexes(&mut self) {
        let packs = existing_packs(self.root);
        for name in names(self.root, ObjectKind::Index) {
            fs::remove_file(self.root.join(name.to_string())).unwrap();
        }
        let entries = packs[0].entries().to_vec();
        let gone = IndexedPack::new(id_of(0xdd), entries, chunk_size()).unwrap();
        let write = |file, packs| write_index(self.root, &self.repository, file, packs);
        write((0xa, &[]), packs.clone());
        write((0xb, &[0xa]), vec![gone]);
        write((0xc, &[0xb]), packs);
        let superseded = [0xa, 0xb].map(|id| ObjectName::Index(id_of(id)));
        flip(self.root, superseded[0], 100);
        self.expected.superseded_indexes.extend(superseded);
    }
}

impl Everything {
    pub fn new() -> Self {
        let template = tempfile::tempdir().unwrap();
        let root = template.path();
        let mut builder = Builder {
            root,
            repository: create(root, PACK_SIZE),
            backups: vec![],
            forgotten: vec![],
            expected: Expected::default(),
        };
        builder.add_dead_packs();
        builder.add_packs_to_empty();
        builder.add_duplicates();
        builder.add_superseded_indexes();
        let Builder {
            repository,
            mut backups,
            forgotten,
            mut expected,
            ..
        } = builder;
        repository.forget(&forgotten).unwrap();
        age_tombstones(root);
        write_file(root, ObjectName::Tmp(id_of(9)), b"left");
        backups.sort_by_key(|(id, _)| *id);
        expected.repacked.sort();
        expected.retired.sort();
        Self {
            template,
            backups,
            expected,
        }
    }

    /// All backups that are left, with their chunks.
    pub fn backups(&self) -> &[Recorded] {
        &self.backups
    }

    pub fn copy(&self) -> TempDir {
        copy_repository(self.template.path())
    }

    /// Checks that exactly the backups are listed, and that each has its whole content.
    pub fn check(&self, root: &Path, case: &str) {
        let repository = Repository::open(root).unwrap();
        let ids: Vec<_> = self.backups.iter().map(|(id, _)| *id).collect();
        assert_eq!(backup_ids(&repository), ids, "{case}");
        for (id, chunks) in &self.backups {
            let read = read_chunks(&repository, id);
            let read = read.unwrap_or_else(|error| panic!("{case}: {id}: {error:?}"));
            assert!(read == *chunks, "{case}: {id}");
        }
    }

    /// Checks that a backup can still use what is stored, and that nothing but what is needed is
    /// left in the end.
    pub fn check_repeated(&self, root: &Path, case: &str) {
        let (repository, _) = open_logged(root);
        // Of these, some are in dead, repacked, damaged and deleted packs.
        let seeds = [0..2, 4..8, 31..32, 40..41, 50..52, 90..91];
        let chunks: Vec<_> = seeds.into_iter().flat_map(noise_chunks).collect();
        let new = back_up(&repository, "new", &chunks);
        let new = new.unwrap_or_else(|error| panic!("{case}: {error:?}"));

        prune_until_quiet(root);

        assert!(read_chunks(&repository, &new).unwrap() == chunks, "{case}");
        assert_eq!(verify(&repository).findings.len(), 0, "{case}");
        repository.forget(&[new]).unwrap();
        self.check(root, case);
        assert_tidy(root, &repository);
        assert_eq!(names(root, ObjectKind::Tmp), [], "{case}");
    }
}
