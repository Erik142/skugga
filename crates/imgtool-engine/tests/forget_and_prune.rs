//! Images can be restored after an earlier backup was forgotten and its space reclaimed
//! (repository-maintenance FR-10, FR-17).
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "../../imgtool-repo/tests/common/mod.rs"]
mod common;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/restore_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restore_run;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;

use std::fs;
use std::num::NonZeroUsize;
use std::path::Path;

use common::fixture::{CHUNK_SIZE, create, packs};
use common::indexes::assert_tidy;
use common::pruned::{age_tombstones, prune};
use common::verified::verify;
use images::{Image, SECTOR, noise};
use imgtool_engine::backup::{Backup, BackupOptions, Control};
use imgtool_engine::report::Report;
use imgtool_engine::source::MemorySource;
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use restore_run::restore_to;
use restored_image::{Held, assert_same_image, expected};
use tempfile::TempDir;

const CHUNK: usize = CHUNK_SIZE as usize;

/// An image with this content, and what a restore of it holds.
fn state(content: Vec<u8>) -> (Vec<u8>, Vec<u8>) {
    let image = Image::new(&[content]);
    let expected = expected(&image, SECTOR, &[Held::All]);
    (image.bytes, expected)
}

fn stored_bytes(root: &Path) -> u64 {
    packs(root).iter().map(|(len, _)| len).sum()
}

/// Backs up with one worker, so chunks are stored in the order of the image.
fn back_up_in_order(image: &[u8], repository: &Repository) -> Report {
    let source = MemorySource::new(image.to_vec());
    let backup = Backup {
        source: &source,
        repository,
        options: &BackupOptions::default(),
        control: &Control {
            progress: &|_| {},
            cancel: &CancelToken::default(),
        },
    };
    backup.run(NonZeroUsize::MIN).unwrap()
}

#[test]
fn later_backups_survive_forgetting_the_first() {
    let first = noise(1, 9 * CHUNK);
    let mut second = first.clone();
    second[..5 * CHUNK].copy_from_slice(&noise(2, 5 * CHUNK));
    let mut third = second.clone();
    third[6 * CHUNK..7 * CHUNK].copy_from_slice(&noise(3, CHUNK));
    // Of the second pack, two chunks belong to the first backup only.
    let root = tempfile::tempdir().unwrap();
    let repository = create(root.path(), 3 * CHUNK_SIZE);
    let states = [first, second, third].map(state);
    let backups = states.each_ref().map(|(image, _)| {
        let report = back_up_in_order(image, &repository);
        report.backup_id
    });
    let before = stored_bytes(root.path());

    repository.forget(&backups[..1]).unwrap();
    let marked = prune(&repository).unwrap();
    assert_eq!(marked.bytes_freed, 0);
    let repacked = stored_bytes(root.path()) - before;
    age_tombstones(root.path());
    let report = prune(&repository).unwrap();

    assert!(!marked.repacked.is_empty());
    assert_eq!(report.deleted, marked.retired);
    let after = stored_bytes(root.path());
    assert_eq!(after, before + repacked - report.bytes_freed);
    // Five chunks were in the first backup only.
    assert!(before - after >= 5 * CHUNK as u64, "{before} {after}");
    assert_tidy(root.path(), &repository);
    assert_eq!(verify(&repository).findings.len(), 0);
    let targets = TempDir::new().unwrap();
    for (backup, (_, expected)) in backups.iter().zip(&states).skip(1) {
        let path = targets.path().join(backup.to_string());
        restore_to(&path, root.path(), &repository, backup).unwrap();
        assert_same_image(&fs::read(&path).unwrap(), expected, &backup.to_string());
    }
}
