//! Links in a repository never lead a removal or a publication out of it, and never hide what a
//! backup needs (repository-maintenance FR-15, FR-17, BR-01, BR-03; format.md section 11).

mod common;
#[cfg(windows)]
#[path = "linked_directories/mount_point.rs"]
mod mount_point;

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use skugga_format::header::ObjectId;
use skugga_format::manifest::{Consistency, Encryption, FileSystem, Manifest, StreamContent};
use skugga_repo::error::{MissingObject, Remedy};
use skugga_repo::prune::PruneReport;
use skugga_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use common::fixture::{
    back_up, chunk_size, content_of, create, files, names, noise_chunks, read_chunks, write_file,
};
use common::links::symlink;
use common::pruned::{age_tombstones, pack_ids, prune};
use common::tombstoned::{TOMBSTONE, path, retire, write_tombstone};

/// A repository that another one has links to.
struct Victim {
    dir: TempDir,
    backup: ObjectId,
    before: std::collections::BTreeMap<PathBuf, Vec<u8>>,
}

impl Victim {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        let backup = back_up(&repository, "victim", &noise_chunks(0..3)).unwrap();
        write_tombstone(dir.path(), &repository, vec![ObjectId::from_bytes([1; 16])]);
        let before = files(dir.path());
        Self {
            dir,
            backup,
            before,
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn assert_untouched(&self, case: &str) {
        assert!(files(self.root()) == self.before, "{case}");
    }
}

fn replace_by_link(target: &Path, link: &Path) {
    if link.exists() {
        fs::remove_dir_all(link).unwrap();
    }
    symlink(target, link);
}

fn assert_refused<T: std::fmt::Debug>(result: Result<T, Error>, case: &str) {
    let is_refused = |error: &Error| match error {
        Error::Storage { source, .. } => source.kind() == ErrorKind::NotADirectory,
        _ => false,
    };
    assert!(result.as_ref().is_err_and(is_refused), "{case}: {result:?}");
}

/// A repository with one backup that needs no blob, so that nothing stops prune. Its partition is
/// not stored.
fn without_blobs() -> (TempDir, Repository) {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), 0);
    let id = ObjectId::from_bytes([9; 16]);
    let mut content = content_of("", 4096, vec![]);
    let stream = &mut content.streams[0];
    stream.content = StreamContent::NotStored;
    stream.consistency = Consistency::NotApplicable;
    stream.encryption = Encryption::Unknown;
    stream.file_system = FileSystem::Unknown;
    let manifest = Manifest::new(repository.id(), id, content, chunk_size()).unwrap();
    write_file(dir.path(), ObjectName::Manifest(id), &manifest.encode());
    (dir, repository)
}

#[test]
fn linked_directories_are_refused_on_windows() {
    type Link = fn(&Path, &Path);
    let kinds: &[(&str, Link)] = &[
        ("symlink", symlink),
        #[cfg(windows)]
        ("junction", common::links::junction),
    ];
    for (kind, link) in kinds {
        let victim = Victim::new();
        let (dir, repository) = without_blobs();
        link(&victim.root().join("packs"), &dir.path().join("packs"));

        let session = repository.start_session(&Default::default());

        assert_refused(session.map(drop), kind);
        victim.assert_untouched(kind);
    }
    #[cfg(windows)]
    mount_point::check_mount_point();
}

#[test]
fn prune_deletes_nothing_through_a_linked_directory() {
    for name in ["packs", "index", "manifests", "tombstones"] {
        let victim = Victim::new();
        let (dir, repository) = without_blobs();
        replace_by_link(&victim.root().join(name), &dir.path().join(name));
        if name != "tombstones" {
            write_tombstone(dir.path(), &repository, pack_ids(victim.root()));
            age_tombstones(dir.path());
        }

        assert_refused(prune(&repository), name);

        victim.assert_untouched(name);
    }
}

/// With a copy of the configuration, the files of the other repository count as valid.
#[test]
fn copied_configuration_gives_no_access_through_a_link() {
    let victim = Victim::new();
    let root = victim.root();
    let repository = Repository::open(root).unwrap();
    let small = back_up(&repository, "", &noise_chunks(8..9)).unwrap();
    let before = files(root);
    let dir = tempfile::tempdir().unwrap();
    fs::copy(root.join("repo.cfg"), dir.path().join("repo.cfg")).unwrap();
    let copied = names(root, ObjectKind::Index).into_iter();
    for name in copied.chain([ObjectName::Manifest(small)]) {
        write_file(dir.path(), name, &fs::read(path(root, name)).unwrap());
    }
    symlink(&root.join("packs"), &dir.path().join("packs"));
    let thief = Repository::open(dir.path()).unwrap();
    write_tombstone(dir.path(), &thief, pack_ids(root));
    age_tombstones(dir.path());

    assert_refused(prune(&thief), "prune");
    assert_refused(thief.forget(&[small]), "forget");

    assert!(files(root) == before);
    assert!(read_chunks(&repository, &victim.backup).unwrap() == noise_chunks(0..3));
}

#[test]
fn forget_deletes_nothing_through_a_link() {
    let victim = Victim::new();
    let (dir, repository) = without_blobs();
    replace_by_link(
        &victim.root().join("manifests"),
        &dir.path().join("manifests"),
    );

    assert_refused(repository.forget(&[victim.backup]), "forget");

    victim.assert_untouched("forget");
}

#[test]
fn retiring_deletes_and_writes_nothing_through_a_link() {
    let victim = Victim::new();
    let (dir, repository) = without_blobs();
    let link = dir.path().join("tombstones");
    replace_by_link(&victim.root().join("tombstones"), &link);

    assert_refused(retire(&repository), "retire");

    victim.assert_untouched("retire");
}

#[test]
fn backup_publishes_nothing_through_a_link() {
    for name in ["packs", "index", "manifests", "tombstones", "tmp"] {
        let victim = Victim::new();
        let (dir, repository) = without_blobs();
        fs::create_dir_all(victim.root().join(name)).unwrap();
        replace_by_link(&victim.root().join(name), &dir.path().join(name));

        let result = back_up(&repository, "", &noise_chunks(4..6));

        assert!(result.is_err(), "{name}: {result:?}");
        victim.assert_untouched(name);
    }
}

/// The directory below `packs/` is chosen by an id, so the storage is asked directly.
#[test]
fn pack_is_not_removed_or_published_through_a_linked_subdirectory() {
    let victim = Victim::new();
    let pack = ObjectName::Pack(pack_ids(victim.root())[0]);
    let (dir, _) = without_blobs();
    let place = path(dir.path(), pack);
    fs::create_dir_all(place.parent().unwrap().parent().unwrap()).unwrap();
    symlink(
        path(victim.root(), pack).parent().unwrap(),
        place.parent().unwrap(),
    );
    let storage = LocalStorage::new(dir.path());
    let mut sibling = pack_ids(victim.root())[0].as_bytes().to_owned();
    sibling[15] ^= 1;
    let sibling = ObjectId::from_bytes(sibling);
    drop(storage.create_tmp(&sibling).unwrap());

    let removed = storage.remove(&pack);
    let published = storage.publish(&sibling, &ObjectName::Pack(sibling));
    let synced = storage.sync_names(&[pack]);

    for result in [removed, published, synced] {
        assert_eq!(result.unwrap_err().kind(), ErrorKind::NotADirectory);
    }
    victim.assert_untouched("packs/xx");
}

fn stopped(result: Result<PruneReport, Error>) -> (MissingObject, Option<ObjectId>, Remedy) {
    match result {
        Err(Error::PruneStopped {
            object,
            backup,
            remedy,
            ..
        }) => (object, backup, remedy),
        other => panic!("{other:?}"),
    }
}

/// Moves a file out of its directory and leaves a link.
fn link_file(root: &Path, name: ObjectName) {
    let moved = root.join("moved");
    fs::rename(path(root, name), &moved).unwrap();
    symlink(&moved, &path(root, name));
}

fn replace_by_directory(root: &Path, name: ObjectName) {
    fs::remove_file(path(root, name)).unwrap();
    fs::create_dir(path(root, name)).unwrap();
}

fn check_irregular_manifest(make_irregular: fn(&Path, ObjectName), has_others: bool) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    let backup = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    if has_others {
        back_up(&repository, "", &noise_chunks(5..6)).unwrap();
    }
    let name = ObjectName::Manifest(backup);
    make_irregular(root, name);
    let before = files(root);

    let found = stopped(prune(&repository));

    let object = MissingObject::File(name);
    assert_eq!(found, (object, Some(backup), Remedy::ReplaceLink));
    assert!(files(root) == before);
}

/// If the manifest was ignored, its data would count as dead.
#[test]
fn prune_stops_at_a_manifest_that_is_no_regular_file() {
    for has_others in [true, false] {
        check_irregular_manifest(link_file, has_others);
        check_irregular_manifest(replace_by_directory, has_others);
    }
}

/// It may be all that marks a bad pack, and may be intact.
#[test]
fn linked_tombstone_is_unusable_and_stays() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repository = create(root, 0);
    back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    write_tombstone(root, &repository, vec![pack_ids(root)[0]]);
    link_file(root, TOMBSTONE);

    let report = prune(&repository).unwrap();
    let unusable: Vec<_> = report
        .unusable_tombstones
        .iter()
        .map(|it| it.file)
        .collect();
    assert_eq!(unusable, [TOMBSTONE]);
    let session = repository.start_session(&Default::default()).unwrap();
    assert_eq!(session.unusable_tombstones()[0].file, TOMBSTONE);
    drop(session);
    assert_eq!(retire(&repository).unwrap().deleted, []);

    assert!(path(root, TOMBSTONE).is_symlink());
}

/// Everything is intact, so nobody should forget a backup because of it.
#[test]
fn advice_for_a_linked_pack_directory_is_not_to_forget() {
    for (is_dangling, expected) in [(false, Remedy::ReplaceLink), (true, Remedy::RestoreAccess)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let repository = create(root, 0);
        let backup = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
        let pack = ObjectName::Pack(pack_ids(root)[0]);
        let directory = path(root, pack).parent().unwrap().to_owned();
        let elsewhere = tempfile::tempdir().unwrap();
        let moved = elsewhere.path().join("moved");
        fs::rename(&directory, &moved).unwrap();
        symlink(&moved, &directory);
        if is_dangling {
            fs::rename(&moved, elsewhere.path().join("away")).unwrap();
        } else {
            assert!(read_chunks(&repository, &backup).unwrap() == noise_chunks(0..3));
        }

        let (object, stopped_by, remedy) = stopped(prune(&repository));

        assert_eq!(remedy, expected);
        assert_eq!(stopped_by, Some(backup));
        let is_pack = matches!(object, MissingObject::File(ObjectName::Pack(_)));
        assert!(is_pack, "{object}");
    }
}

/// A repository with two backups whose packs are in different directories, and the first backup with
/// its pack. The directory of a pack follows from its random id, so two packs can share one.
fn with_two_pack_directories() -> (TempDir, Repository, ObjectId, ObjectId) {
    loop {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        let backup = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
        let pack = pack_ids(dir.path())[0];
        back_up(&repository, "", &noise_chunks(5..6)).unwrap();
        let directory = pack.as_bytes()[0];
        let packs = pack_ids(dir.path()).into_iter();
        if packs.filter(|it| it.as_bytes()[0] == directory).count() == 1 {
            return (dir, repository, backup, pack);
        }
    }
}

/// A retired pack without live blobs is not gone only because its directory is a link for a
/// while. Without the tombstone, a later backup would reuse what may be bad in it.
#[test]
fn tombstone_of_a_pack_behind_a_link_stays() {
    let (dir, repository, backup, pack) = with_two_pack_directories();
    let root = dir.path();
    // The other backup keeps the prune from having nothing to do.
    repository.forget(&[backup]).unwrap();
    write_tombstone(root, &repository, vec![pack]);
    let directory = path(root, ObjectName::Pack(pack))
        .parent()
        .unwrap()
        .to_owned();
    let elsewhere = tempfile::tempdir().unwrap();
    let moved = elsewhere.path().join("moved");
    fs::rename(&directory, &moved).unwrap();
    symlink(&moved, &directory);

    prune(&repository).unwrap();

    assert!(path(root, TOMBSTONE).exists());
}
