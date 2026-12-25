//! A prune while another process restores (repository-maintenance FR-23).
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-repo/tests/common/mod.rs"]
mod common;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/hooked.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod hooked;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use common::child::{Child, run_as_child};
use common::fixture::{backup_ids, create, files, flip, names};
use common::indexes::assert_tidy;
use common::pruned::{age_tombstones, prune};
use hooked::HookedTarget;
use images::{Image, noise};
use imgtool_engine::target_file::{Existing, TargetFile};
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::ObjectKind;
use restored_image::assert_same_image;
use stored_backup::restore_run::restore_quietly;
use stored_backup::{CHUNK, StoredBackup};

fn read_line() -> String {
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
    line.trim_end().into()
}

/// The child: restores the only backup to the path that it reads, and waits for another line when
/// it has written the first chunk.
fn restore_slowly(root: &Path) {
    let repository = Repository::open(root).unwrap();
    let backup = backup_ids(&repository)[0];
    let target = TargetFile::open(Path::new(&read_line()), root, Existing::Refuse).unwrap();
    let mut target = HookedTarget::new(target, |operations| {
        if operations == 3 {
            eprintln!("restoring");
            read_line();
        }
    });
    restore_quietly(&repository, &backup, &mut target).unwrap();
}

/// Packs, index files and tombstones.
fn deletable(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = files(root);
    let kinds = ["packs", "index", "tombstones"].map(|kind| root.join(kind));
    files.retain(|path, _| kinds.iter().any(|kind| path.starts_with(kind)));
    files
}

#[test]
fn sweep_waits_for_readers() {
    run_as_child(restore_slowly);
    let root = tempfile::tempdir().unwrap();
    // One blob in each pack.
    let repository = create(root.path(), 0);
    let first = StoredBackup::first_in((root, repository), Image::new(&[noise(1, 3 * CHUNK)]));
    let changed = [noise(1, CHUNK), noise(2, 3 * CHUNK)].concat();
    let second = StoredBackup::first_in((first.root, first.repository), Image::new(&[changed]));
    let (root, repository) = (second.root.path(), &second.repository);
    repository.forget(&[first.id]).unwrap();
    assert!(!prune(repository).unwrap().retired.is_empty());
    age_tombstones(root);
    flip(root, names(root, ObjectKind::Index)[0], 100);
    repository.rebuild_index(&CancelToken::default()).unwrap();
    let before = deletable(root);
    let target = tempfile::tempdir().unwrap();
    let target = target.path().join("disk.img");
    let mut child = Child::start("sweep_waits_for_readers", root);
    writeln!(child.input.as_mut().unwrap(), "{}", target.display()).unwrap();
    assert_eq!(child.line(), "restoring");

    let report = prune(repository).unwrap();

    assert!(report.is_sweep_skipped);
    assert_eq!(report.deleted, []);
    assert!(deletable(root) == before);
    child.finish();
    assert_same_image(&fs::read(&target).unwrap(), &second.image, "restored");

    let report = prune(repository).unwrap();
    assert!(!report.is_sweep_skipped);
    assert!(!report.deleted.is_empty());
    assert_tidy(root, repository);
}
