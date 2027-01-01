//! An intact file of another repository is not damaged, and is never deleted
//! (repository-maintenance FR-12, FR-13, FR-15, FR-17; format-freeze FR-03).

mod common;

use std::fs;
use std::path::Path;

use skugga_format::blob::{Blob, BlobType};
use skugga_format::config::ChunkSize;
use skugga_format::header::{FileHeader, ObjectId};
use skugga_format::index::{Index, IndexedPack};
use skugga_format::pack::PackBuilder;
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::Remedy;
use skugga_repo::storage::{ObjectKind, ObjectName};
use skugga_repo::verify::{DamagedObject, Finding, VerifyOptions};
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use common::fixture::{
    CHUNK_SIZE, back_up, create, files, flip, names, noise, noise_chunks, read_chunks, write_file,
};
use common::pruned::{age_tombstones, copy_repository, pack_ids, prune};
use common::tombstoned::{TOMBSTONE, path, retire, write_tombstone};

/// All kinds that can come from another repository.
const KINDS: [ObjectKind; 4] = [
    ObjectKind::Manifest,
    ObjectKind::Index,
    ObjectKind::Tombstone,
    ObjectKind::Pack,
];

/// Two repositories, each with a backup.
struct Two {
    own: TempDir,
    repository: Repository,
    backup: ObjectId,
    other: TempDir,
}

impl Two {
    fn new() -> Self {
        let (own, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let repository = create(own.path(), 0);
        let backup = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
        let foreign = create(other.path(), 0);
        back_up(&foreign, "", &noise_chunks(4..6)).unwrap();
        write_tombstone(other.path(), &foreign, pack_ids(own.path()));
        Self {
            own,
            repository,
            backup,
            other,
        }
    }

    fn root(&self) -> &Path {
        self.own.path()
    }

    /// Brings a file of the other repository into this one.
    fn add(&self, kind: ObjectKind) -> ObjectName {
        let name = names(self.other.path(), kind)[0];
        let file = fs::read(path(self.other.path(), name)).unwrap();
        write_file(self.root(), name, &file);
        name
    }

    fn assert_complete(&self) {
        let chunks = read_chunks(&self.repository, &self.backup).unwrap();
        assert!(chunks == noise_chunks(0..2));
    }
}

fn assert_foreign<T: std::fmt::Debug>(result: Result<T, Error>, expected: ObjectName) {
    let is_foreign = matches!(&result, Err(Error::Foreign { object }) if *object == expected);
    assert!(is_foreign, "{result:?}");
}

fn assert_stops_prune(two: &Two, name: ObjectName) {
    let result = prune(&two.repository);
    let Err(Error::PruneStopped { remedy, source, .. }) = result else {
        panic!("{result:?}");
    };
    assert_eq!(remedy, Remedy::MoveForeignFile);
    assert_foreign::<()>(Err(*source), name);
}

#[test]
fn foreign_manifest_is_not_forgotten() {
    let two = Two::new();
    let name = two.add(ObjectKind::Manifest);
    let ObjectName::Manifest(id) = name else {
        unreachable!()
    };
    let before = files(two.root());

    let result = two.repository.forget(&[id]);

    assert_foreign(result, name);
    assert_stops_prune(&two, name);
    assert!(files(two.root()) == before);

    // Nobody can use it any more, whatever its header says.
    flip(two.root(), name, 100);
    two.repository.forget(&[id]).unwrap();
    assert!(!path(two.root(), name).exists());
}

#[test]
fn foreign_index_is_never_superseded_or_deleted() {
    let two = Two::new();
    let name = two.add(ObjectKind::Index);
    let before = files(two.root());
    assert_stops_prune(&two, name);
    assert!(files(two.root()) == before);

    let cancel = CancelToken::default();
    let report = two.repository.rebuild_index(&cancel).unwrap();

    assert_eq!(report.superseded_indexes, []);
    let left_out: Vec<_> = report.unreadable_indexes.iter().map(|it| it.file).collect();
    assert_eq!(left_out, [name]);
    assert_stops_prune(&two, name);
    // Not even if an index of this repository supersedes it.
    let ObjectName::Index(id) = name else {
        unreachable!()
    };
    let own = ObjectId::from_bytes([1; 16]);
    let index = Index::new(two.repository.id(), own, vec![id], vec![]).unwrap();
    write_file(two.root(), ObjectName::Index(own), &index.encode());
    assert_stops_prune(&two, name);
    assert!(path(two.root(), name).exists());
    two.assert_complete();
}

#[test]
fn foreign_pack_stays() {
    for is_indexed in [false, true] {
        let two = Two::new();
        let name = two.add(ObjectKind::Pack);
        let ObjectName::Pack(pack) = name else {
            unreachable!()
        };
        if is_indexed {
            let packs = common::indexes::existing_packs(two.other.path());
            let packs = packs.into_iter().filter(|it| it.id() == pack).collect();
            common::indexes::write_index(two.root(), &two.repository, (1, &[]), packs);
        }
        write_tombstone(two.root(), &two.repository, vec![pack]);
        age_tombstones(two.root());

        let report = prune(&two.repository).unwrap();

        assert_eq!(report.deleted, [], "indexed: {is_indexed}");
        assert!(path(two.root(), name).exists());
        let damaged: Vec<_> = report.damaged.iter().map(|it| it.pack).collect();
        assert_eq!(damaged, [pack]);
        two.assert_complete();
    }
}

#[test]
fn foreign_tombstone_permits_nothing_and_stays() {
    let two = Two::new();
    assert_eq!(two.add(ObjectKind::Tombstone), TOMBSTONE);
    age_tombstones(two.root());
    let packs = pack_ids(two.root());

    let report = prune(&two.repository).unwrap();
    assert_eq!(report.unusable_tombstones[0].file, TOMBSTONE);
    assert_eq!(retire(&two.repository).unwrap().deleted, []);

    assert!(path(two.root(), TOMBSTONE).exists());
    assert_eq!(pack_ids(two.root()), packs);
    two.assert_complete();
}

fn verify(repository: &Repository) -> Vec<Finding> {
    let report = repository.verify(&VerifyOptions::default(), &CancelToken::default());
    report.unwrap().findings
}

fn error_of(findings: Vec<Finding>, name: ObjectName) -> Error {
    let mut findings = findings.into_iter();
    let finding = findings.find(|it| it.object == DamagedObject::File(name));
    finding
        .unwrap_or_else(|| panic!("{name} is not reported"))
        .error
}

/// format-freeze AC-05.
#[test]
fn damaged_repository_id_is_damage() {
    let two = Two::new();
    write_tombstone(two.root(), &two.repository, vec![]);
    for kind in KINDS {
        let copy = copy_repository(two.root());
        let name = names(copy.path(), kind)[0];
        let path = path(copy.path(), name);
        let mut file = fs::read(&path).unwrap();
        file[16] ^= 1;
        fs::write(&path, file).unwrap();
        let repository = Repository::open(copy.path()).unwrap();

        let error = error_of(verify(&repository), name);

        let is_damage = matches!(error, Error::Corrupt { object, .. } if object == name);
        assert!(is_damage, "{kind:?}: {error:?}");
        if let ObjectName::Manifest(id) = name {
            repository.forget(&[id]).unwrap();
            assert!(!path.exists());
        }
    }
}

/// format-freeze AC-06. An index and a tombstone of this repository list the foreign pack.
#[test]
fn intact_foreign_file_stays_foreign() {
    for kind in KINDS {
        let two = Two::new();
        let name = two.add(kind);
        if let ObjectName::Pack(pack) = name {
            write_tombstone(two.root(), &two.repository, vec![pack]);
            let packs = common::indexes::existing_packs(two.root());
            common::indexes::write_index(two.root(), &two.repository, (1, &[]), packs);
        }
        age_tombstones(two.root());
        let before = files(two.root());

        assert_foreign::<()>(Err(error_of(verify(&two.repository), name)), name);
        let error = match prune(&two.repository) {
            Err(Error::PruneStopped { source, .. }) => *source,
            Ok(mut report) if kind == ObjectKind::Pack => report.damaged.remove(0).error,
            Ok(mut report) => report.unusable_tombstones.remove(0).error,
            Err(error) => panic!("{kind:?}: {error:?}"),
        };
        assert_foreign::<()>(Err(error), name);
        if let ObjectName::Manifest(id) = name {
            assert_foreign(two.repository.forget(&[id]), name);
        }

        assert!(files(two.root()) == before, "{kind:?}");
        two.assert_complete();
    }
}

/// Another chunk size makes the content of a foreign file invalid here, but not the file.
#[test]
fn foreign_files_with_larger_chunks_stay_foreign() {
    let two = Two::new();
    let (other, id) = (ObjectId::from_bytes([8; 16]), ObjectId::from_bytes([9; 16]));
    let chunk_size = ChunkSize::new(4 * CHUNK_SIZE).unwrap();
    let raw = noise(9, 4 * CHUNK_SIZE as usize);
    let blob = Blob::new(BlobType::Data, &raw, chunk_size).unwrap();
    let mut pack = Vec::new();
    let mut builder = PackBuilder::start(FileHeader::new(other, id), &mut pack);
    builder.append(&blob.compress(), &mut pack).unwrap();
    let entries = builder.finish(&mut pack);
    let listed = IndexedPack::new(id, entries, chunk_size).unwrap();
    let index = Index::new(other, id, vec![], vec![listed]).unwrap();
    write_file(two.root(), ObjectName::Pack(id), &pack);
    write_file(two.root(), ObjectName::Index(id), &index.encode());

    let report = two.repository.rebuild_index(&CancelToken::default());

    let mut report = report.unwrap();
    assert_eq!(report.superseded_indexes, []);
    let pack = report.unreadable_packs.remove(0).error;
    assert_foreign::<()>(Err(pack), ObjectName::Pack(id));
    let index = report.unreadable_indexes.remove(0).error;
    assert_foreign::<()>(Err(index), ObjectName::Index(id));
}
