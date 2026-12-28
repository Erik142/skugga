//! A source image that is a file of the repository is refused, whatever path leads to it
//! (windows-storage FR-19). The tests of other systems are in `backup_source` and
//! `restore_contract`.
#![cfg(windows)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-repo/tests/common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;

use std::fs;
use std::path::Path;

use backup_run::{new_repository, run};
use images::{Image, noise};
use share::Share;
use skugga_engine::Error;
use skugga_engine::image::ImageFile;
use skugga_repo::Repository;
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;

/// Backs up the image at `path`, and expects that it is taken for a file of the repository.
#[track_caller]
fn assert_refused(path: &Path, repository: &Repository) {
    let result = run(&ImageFile::open(path).unwrap(), repository);
    assert!(
        matches!(&result, Err(Error::InvalidArgument { detail }) if *detail == "the image is inside the repository"),
        "{path:?}: {result:?}"
    );
}

/// windows-storage AC-24.
#[test]
fn source_image_in_repository_is_refused_on_windows() {
    let (root, repository) = new_repository(CHUNK);
    let in_tmp = root.path().join("tmp").join("disk.img");
    fs::create_dir_all(in_tmp.parent().unwrap()).unwrap();
    let bytes = Image::new(&[noise(1, CHUNK)]).bytes;
    fs::write(&in_tmp, &bytes).unwrap();
    let elsewhere = TempDir::new().unwrap();
    let linked = elsewhere.path().join("linked.img");
    fs::hard_link(&in_tmp, &linked).unwrap();

    assert_refused(&linked, &repository);

    let shares = [Share::new(root.path()), Share::new(root.path())];
    let shared = Repository::open(shares[0].path()).unwrap();
    assert_refused(&shares[1].path().join(r"tmp\disk.img"), &shared);
    // One of the two on the local path.
    assert_refused(&shares[1].path().join(r"tmp\disk.img"), &repository);
    assert_refused(&linked, &shared);

    for path in [&in_tmp, &linked] {
        assert!(fs::read(path).unwrap() == bytes, "{path:?}");
    }
}

#[test]
fn source_image_is_compared_with_every_file_of_the_repository() {
    let (root, repository) = new_repository(CHUNK);
    let elsewhere = TempDir::new().unwrap();
    let path = |name| elsewhere.path().join(name);
    fs::write(path("disk.img"), Image::new(&[noise(1, CHUNK)]).bytes).unwrap();
    // Another name outside of the repository does no harm.
    fs::hard_link(path("disk.img"), path("other.img")).unwrap();
    run(&ImageFile::open(&path("disk.img")).unwrap(), &repository).unwrap();

    fs::hard_link(root.path().join("repo.cfg"), path("repo.cfg")).unwrap();
    let manifests = fs::read_dir(root.path().join("manifests")).unwrap();
    let manifest = manifests.map(|entry| entry.unwrap().path()).next().unwrap();
    fs::hard_link(manifest, path("manifest")).unwrap();

    for name in ["repo.cfg", "manifest"] {
        assert_refused(&path(name), &repository);
    }
}
