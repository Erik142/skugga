//! An older program deletes nothing from a repository that a newer one writes to (format.md
//! section 10).

mod common;

use std::path::Path;

use skugga_format::Feature;
use skugga_format::header::ObjectId;
use skugga_repo::error::MissingObject;
use skugga_repo::storage::{ObjectKind, ObjectName};
use skugga_repo::{Error, Repository};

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

fn is_unsupported(error: &Error, expected: Feature) -> bool {
    matches!(error, Error::Unsupported { what } if *what == expected)
}

fn assert_refused<T: std::fmt::Debug>(result: Result<T, Error>, case: &str) {
    let refused = result.expect_err(case);
    let expected = Feature::MinorVersion(1);
    assert!(is_unsupported(&refused, expected), "{case}: {refused:?}");
}

fn assert_newer_major<T: std::fmt::Debug>(result: Result<T, Error>, case: &str) {
    let refused = result.expect_err(case);
    let expected = Feature::MajorVersion(2);
    assert!(is_unsupported(&refused, expected), "{case}: {refused:?}");
}

/// A manifest stops prune, and is named with the cause. An index file or a tombstone is refused
/// while loading, before prune starts.
fn assert_prune_refused<T: std::fmt::Debug>(
    result: Result<T, Error>,
    (name, case): (ObjectName, &str),
) {
    let case = &format!("{case}, {name}");
    let result = match (result.expect_err(case), name) {
        (Error::PruneStopped { object, source, .. }, ObjectName::Manifest(_)) => {
            assert!(
                matches!(object, MissingObject::File(file) if file == name),
                "{case}: {object:?}"
            );
            *source
        }
        (error, ObjectName::Manifest(_)) => panic!("{case}: {error:?}"),
        (error, _) => error,
    };
    assert_newer_major::<T>(Err(result), case);
}

/// The manifests, the index files and the tombstone.
fn versioned_files(root: &Path) -> Vec<ObjectName> {
    let kinds = [ObjectKind::Manifest, ObjectKind::Index];
    let names = kinds.into_iter().flat_map(|kind| names(root, kind));
    let names: Vec<_> = names.chain([TOMBSTONE]).collect();
    assert_eq!(names.len(), 5);
    names
}

#[test]
fn newer_minor_version_of_any_file_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let first = repository_with_everything(dir.path());
    for name in versioned_files(dir.path()) {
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

/// format-freeze AC-07.
#[test]
fn newer_major_version_stops_deletions() {
    let dir = tempfile::tempdir().unwrap();
    let first = repository_with_everything(dir.path());
    for name in versioned_files(dir.path()) {
        let copy = copy_repository(dir.path());
        raise_version(&path(copy.path(), name), 8);
        let before = files(copy.path());
        let repository = Repository::open(copy.path()).unwrap();

        assert_newer_major(repository.forget(&[first]), &format!("forget, {name}"));
        assert_prune_refused(prune(&repository), (name, "prune"));
        let dry = repository.prune_dry_run(&Default::default());
        assert_prune_refused(dry, (name, "dry run"));
        assert_newer_major(retire(&repository), &format!("retire, {name}"));

        assert!(files(copy.path()) == before, "{name}");
    }
}
