//! Directories that cannot be flushed, although the storage offers it (windows-storage FR-05).

mod common;

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use skugga_repo::error::StorageOp;
use skugga_repo::storage::{DirectoryFlush, FlushError, LocalStorage, VolumeKind};
use skugga_repo::{Error, Repository};

use common::fixture::{back_up, backup_ids, files, noise_chunks};
use common::pruned::{Duplicated, prune};

/// Answers every flush of a directory with an error of a volume.
#[derive(Debug, Clone, Copy)]
struct Failing {
    code: i32,
    volume: VolumeKind,
}

impl DirectoryFlush for Failing {
    fn flush(&self, _: &Path) -> Result<(), FlushError> {
        Err(FlushError {
            source: io::Error::from_raw_os_error(self.code),
            volume: Some(self.volume),
        })
    }
}

fn open(root: &Path, flush: Failing) -> Repository {
    let storage = LocalStorage::new(root).with_directory_flush(Box::new(flush));
    Repository::open_in(Box::new(storage)).unwrap()
}

/// Everything that a repository holds is still there, and it has no other backups. A failed backup
/// may leave more files.
fn assert_nothing_deleted(scenario: &Duplicated, before: &BTreeMap<PathBuf, Vec<u8>>, case: &str) {
    let after = files(scenario.root());
    for (path, content) in before {
        assert!(after.get(path) == Some(content), "{case}: {path:?}");
    }
    let repository = Repository::open(scenario.root()).unwrap();
    let mut backups = scenario.backups;
    backups.sort();
    assert_eq!(backup_ids(&repository), backups, "{case}");
}

fn assert_flush_failed<T: std::fmt::Debug>(result: Result<T, Error>, case: &str) {
    let is_expected = matches!(
        result,
        Err(Error::Storage {
            op: StorageOp::Flush,
            ..
        })
    );
    assert!(is_expected, "{case}: {result:?}");
}

#[test]
fn failed_directory_flush_stops_the_run() {
    // An input/output error, and those that mean "not offered" elsewhere.
    let failures = [
        (1117, VolumeKind::Share),
        (1117, VolumeKind::LocalNtfs),
        (1, VolumeKind::LocalNtfs),
        (50, VolumeKind::LocalNtfs),
        (87, VolumeKind::LocalNtfs),
    ];
    let scenario = Duplicated::new();
    let before = files(scenario.root());
    for (code, volume) in failures {
        let repository = open(scenario.root(), Failing { code, volume });
        let case = |run| format!("{run}: error {code} of {volume:?}");

        let backup = back_up(&repository, "", &noise_chunks(5..7));
        assert_flush_failed(backup, &case("backup"));
        assert_nothing_deleted(&scenario, &before, &case("backup"));
        let forgotten = repository.forget(&scenario.backups[..1]);
        assert_flush_failed(forgotten, &case("forget"));
        assert_nothing_deleted(&scenario, &before, &case("forget"));
        assert_flush_failed(prune(&repository), &case("prune"));
        assert_nothing_deleted(&scenario, &before, &case("prune"));
        assert!(!repository.lacks_durable_names(), "{}", case("flag"));
    }
    // The prune had something to delete.
    let repository = Repository::open(scenario.root()).unwrap();
    assert_eq!(prune(&repository).unwrap().deleted, scenario.packs[0]);
}

/// The error of the operating system reaches the user, with the directory.
#[test]
fn error_names_the_directory() {
    let scenario = Duplicated::new();
    let volume = VolumeKind::LocalNtfs;
    let repository = open(scenario.root(), Failing { code: 50, volume });
    let Err(Error::Storage { source, .. }) = repository.forget(&scenario.backups) else {
        panic!("the flush did not fail");
    };
    let message = source.to_string();
    let root = scenario.root().display().to_string();
    assert!(message.contains(&root), "{message}");
}
