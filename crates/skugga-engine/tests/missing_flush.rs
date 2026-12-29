//! Backing up to storage that does not offer to flush directories (windows-storage FR-04).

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
#[cfg(windows)]
#[path = "../../skugga-repo/tests/common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;

use std::io;
use std::path::Path;

use backup_run::{new_repository, run};
use images::{Image, noise};
use skugga_engine::report::Warning;
use skugga_engine::source::MemorySource;
use skugga_repo::Repository;
use skugga_repo::storage::{DirectoryFlush, FlushError, LocalStorage, VolumeKind};

const CHUNK: usize = 64 << 10;

/// Answers every flush of a directory like a share that does not offer it.
#[derive(Debug)]
struct ShareAnswering(i32);

impl DirectoryFlush for ShareAnswering {
    fn flush(&self, _: &Path) -> Result<(), FlushError> {
        Err(FlushError {
            source: io::Error::from_raw_os_error(self.0),
            volume: Some(VolumeKind::Share),
        })
    }
}

/// Backs up twice. The second run has the warning again, but not twice.
fn expect_one_warning_per_run(repository: &Repository, case: &str) {
    let source = MemorySource::new(Image::new(&[noise(1, 3 * CHUNK)]).bytes);
    for run_number in 1..=2 {
        let report = run(&source, repository).unwrap();

        let case = format!("{case}, run {run_number}");
        assert_eq!(report.warnings, [Warning::NamesNotDurable], "{case}");
        assert_eq!(repository.backups().unwrap().valid.len(), run_number);
    }
}

#[test]
fn missing_directory_flush_is_a_warning() {
    // Invalid function, not supported, invalid parameter.
    for code in [1, 50, 87] {
        let (directory, _) = new_repository(CHUNK);
        let storage = LocalStorage::new(directory.path());
        let storage = storage.with_directory_flush(Box::new(ShareAnswering(code)));
        let repository = Repository::open_in(Box::new(storage)).unwrap();

        expect_one_warning_per_run(&repository, &format!("error {code}"));
    }
}

/// With the answers of Windows itself. If it did not say that this is a share, the missing flush
/// would be a failure.
#[cfg(windows)]
#[test]
fn backup_to_a_real_share_warns_once() {
    let (directory, _) = new_repository(CHUNK);
    let share = share::Share::new(directory.path());
    let repository = Repository::open(share.path()).unwrap();

    expect_one_warning_per_run(&repository, "real share");
}
