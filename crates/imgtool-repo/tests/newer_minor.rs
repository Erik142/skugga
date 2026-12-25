//! An older program deletes nothing from a repository that a newer one writes to (format.md
//! section 10).

mod common;

use std::path::Path;

use imgtool_format::Feature;
use imgtool_format::header::ObjectId;
use imgtool_repo::storage::{ObjectKind, ObjectName};
use imgtool_repo::{Error, Repository};

use common::fixture::{back_up, create, files, names, noise_chunks, raise_version};
use common::pruned::{copy_repository, prune};
use common::tombstoned::{TOMBSTONE, path, retire, write_tombstone};

/// Two backups, of which the first is returned, and a tombstone.
fn repository_with_everything(root: &Path) -> ObjectId {
    let repository = create(root, 0);
    let first = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
    back_up(&repository, "", &noise_chunks(1..3)).unwrap();
    write_tombstone(root, &repository, vec![]);
    first
}

fn assert_refused<T: std::fmt::Debug>(result: Result<T, Error>, case: &str) {
    let expected = Feature::MinorVersion(1);
    let is_refused = matches!(&result, Err(Error::Unsupported { what }) if *what == expected);
    assert!(is_refused, "{case}: {result:?}");
}

#[test]
fn newer_minor_version_of_any_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let first = repository_with_everything(dir.path());
    let kinds = [ObjectKind::Manifest, ObjectKind::Index];
    let names = kinds.into_iter().flat_map(|kind| names(dir.path(), kind));
    let names: Vec<ObjectName> = names.chain([TOMBSTONE]).collect();
    assert_eq!(names.len(), 5);
    for name in names {
        let copy = copy_repository(dir.path());
        raise_version(&path(copy.path(), name), 10);
        let before = files(copy.path());
        let repository = Repository::open(copy.path()).unwrap();

        // The file of another backup counts as well.
        assert_refused(repository.forget(&[first]), &format!("forget, {name}"));
        assert_refused(prune(&repository), &format!("prune, {name}"));
        let dry = repository.prune_dry_run(&Default::default());
        assert_refused(dry, &format!("dry run, {name}"));
        assert_refused(retire(&repository), &format!("retire, {name}"));

        assert!(files(copy.path()) == before, "{name}");
    }
}
