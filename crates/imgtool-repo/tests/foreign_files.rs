//! A file whose intact header names another repository is not damaged, and is never deleted
//! (repository-maintenance FR-12, FR-13, FR-15, FR-17).

mod common;

use std::fs;
use std::path::Path;

use imgtool_format::header::ObjectId;
use imgtool_format::index::Index;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::error::Remedy;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::{Error, Repository};
use tempfile::TempDir;

use common::fixture::{back_up, create, files, flip, names, noise_chunks, read_chunks, write_file};
use common::pruned::{age_tombstones, pack_ids, prune};
use common::tombstoned::{TOMBSTONE, path, retire, write_tombstone};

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

    // Its header still says whose it is.
    flip(two.root(), name, 100);
    assert_foreign(two.repository.forget(&[id]), name);

    // The control: nothing says that anybody else needs it.
    flip(two.root(), name, 0);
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
