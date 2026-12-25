//! Others who use or change the target while it is restored (image-restore FR-15, BR-03).
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/hooked.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod hooked;
#[path = "support/images.rs"]
mod images;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;

use std::fs::{self, File};
use std::io;
use std::path::Path;

use hooked::HookedTarget;
use imgtool_engine::Error;
use imgtool_engine::report::RestoreReport;
use imgtool_engine::target_file::Existing;
use restored_image::assert_same_image;
use stored_backup::StoredBackup;
use tempfile::TempDir;

/// Discard, length, two chunks, flush, two tables, flush.
const OPERATIONS: usize = 8;

fn is_in_use(result: &Result<(), Error>) -> bool {
    let expected = "the target is in use";
    matches!(result, Err(Error::InvalidArgument { detail }) if *detail == expected)
}

/// Restores to `path`, and calls `before` with the number of earlier operations before each one.
fn restore_with(
    backup: &StoredBackup,
    path: &Path,
    before: impl FnMut(usize),
) -> Result<RestoreReport, Error> {
    let target = backup.open(path, Existing::Overwrite).unwrap();
    let mut target = HookedTarget::new(target, before);
    let result = backup.restore_to(&mut target);
    assert_eq!(target.operations, OPERATIONS);
    result
}

/// A second restore is refused at any time of the first one, which completes.
#[test]
fn target_of_another_restore_is_refused() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let (old, new) = (directory.path().join("old"), directory.path().join("new"));
    fs::write(&old, "old").unwrap();
    // The new one is there after the first operation.
    for (path, first_refusal) in [(&old, 0), (&new, 1)] {
        let case = path.display().to_string();
        let assert_in_use = |operation| {
            let second = backup.open(path, Existing::Overwrite).map(drop);
            assert_eq!(is_in_use(&second), operation >= first_refusal, "{second:?}");
        };

        restore_with(&backup, path, assert_in_use).unwrap();

        assert_same_image(&fs::read(path).unwrap(), &backup.image, &case);
        backup.restore(path, Existing::Overwrite).unwrap();
    }
}

#[test]
fn only_one_of_two_restores_creates_the_target() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("disk.img");
    let mut targets = [(); 2].map(|()| backup.open(&path, Existing::Overwrite).unwrap());

    backup.restore_to(&mut targets[0]).unwrap();
    let result = backup.restore_to(&mut targets[1]);

    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
    assert_same_image(&fs::read(&path).unwrap(), &backup.image, "first");
}

/// Success would say that the path now leads to the restored image, and nothing else to it.
#[test]
fn target_that_changed_while_it_was_written_is_reported_as_incomplete() {
    type Change = fn(&Path) -> io::Result<()>;
    let cases: [(&str, Change); 6] = [
        ("removed", |path| fs::remove_file(path)),
        ("renamed", |path| {
            fs::rename(path, path.with_extension("renamed"))
        }),
        ("replaced", |path| {
            fs::copy(path, path.with_extension("copy"))?;
            fs::rename(path.with_extension("copy"), path)
        }),
        ("second name", |path| {
            fs::hard_link(path, path.with_extension("second"))
        }),
        ("cut off", |path| {
            let file = File::options().write(true).open(path)?;
            file.set_len(file.metadata()?.len() - 1)
        }),
        ("extended", |path| {
            let file = File::options().write(true).open(path)?;
            file.set_len(file.metadata()?.len() + 1)
        }),
    ];
    let backup = StoredBackup::new();
    for (case, change) in cases {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("disk.img");
        let mut changes = vec![None; OPERATIONS - 1];
        changes.push(Some(change));

        let result = restore_with(&backup, &path, |operation| {
            changes[operation]
                .map_or(Ok(()), |change| change(&path))
                .unwrap();
        });

        assert!(
            matches!(&result, Err(Error::IncompleteTarget { source })
                if matches!(**source, Error::Target { .. })),
            "{case}: {result:?}"
        );
    }
}
