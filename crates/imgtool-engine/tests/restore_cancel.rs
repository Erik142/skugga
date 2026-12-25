//! Cancelled restores (image-restore FR-15, FR-20, FR-22).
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
#[path = "support/overwritten.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod overwritten;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;
#[path = "support/tables.rs"]
mod tables;

use std::env;
use std::hash::{BuildHasher, RandomState};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use hooked::{HookedTarget, open_hooked};
use images::{Image, noise};
use imgtool_engine::Error;
use imgtool_engine::backup::Control;
use imgtool_engine::progress::{Phase, Progress};
use imgtool_engine::restore::restore;
use imgtool_engine::target_file::Existing;
use imgtool_repo::cancel::CancelToken;
use overwritten::{Overwritten, State};
use stored_backup::CHUNK;

const CANCELS: usize = 20;
const CHUNKS: usize = 40;
/// Discarding, the length, all chunks and a flush come before the tables.
const BEFORE_TABLES: usize = CHUNKS + 3;
/// Both tables and a flush.
const OPERATIONS: usize = BEFORE_TABLES + 3;
/// Repeats a run of the test.
const SEED: &str = "IMGTOOL_CANCEL_SEED";

fn seed() -> u64 {
    let seed = match env::var(SEED) {
        Ok(seed) => seed.parse().unwrap(),
        // `noise` uses the lower half of a seed.
        Err(_) => RandomState::new().hash_one(0) >> 32,
    };
    println!("{SEED}={seed}");
    seed
}

/// [`CANCELS`] numbers below `end`.
fn random_points(seed: u64, end: usize) -> Vec<usize> {
    let bytes = noise(seed, CANCELS * 8);
    let words = bytes.as_chunks().0.iter();
    words
        .map(|word| (u64::from_le_bytes(*word) % end as u64) as usize)
        .collect()
}

fn many_chunks() -> Overwritten {
    Overwritten::of(Image::new(&[noise(1, CHUNKS * CHUNK)]))
}

/// Restores over the old image and cancels during an operation of the target. Returns the number
/// of operations.
fn cancel_in_operation(scenario: &Overwritten, operation: usize) -> (Result<(), Error>, usize) {
    scenario.reset();
    let cancel = CancelToken::default();
    let target = scenario.backup.open(&scenario.path, Existing::Overwrite);
    let mut target = HookedTarget::new(target.unwrap(), |operations| {
        if operations == operation {
            cancel.cancel();
        }
    });
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &cancel,
    };
    let backup = &scenario.backup;
    let result = restore(&backup.repository, &backup.id, &mut target, &control);
    (result.map(drop), target.operations)
}

#[track_caller]
fn assert_incomplete(scenario: &Overwritten, result: &Result<(), Error>, case: &str) {
    assert!(
        matches!(result, Err(Error::IncompleteTarget { source })
            if matches!(**source, Error::Cancelled)),
        "{case}: {result:?}"
    );
    scenario.assert_no_table(case);
}

#[test]
fn cancelled_restore_is_incomplete() {
    let seed = seed();
    let scenario = many_chunks();
    let mut points = random_points(seed, BEFORE_TABLES);
    // While the target is discarded, and in the flush before the tables.
    points.extend([0, BEFORE_TABLES - 1]);
    for operation in points {
        let case = format!("seed {seed}, in operation {operation}");

        let (result, operations) = cancel_in_operation(&scenario, operation);

        assert_incomplete(&scenario, &result, &case);
        // The length follows discarding without a check in between.
        assert!(operations <= operation.max(1) + 1, "{case}: goes on");
    }
    scenario.repeat("after the last cancel");
}

/// Restores and cancels on the last event of a phase.
fn cancel_at_the_end_of(phase: Phase, scenario: &Overwritten, path: &Path) -> Result<(), Error> {
    let cancel = CancelToken::default();
    let on_progress = |progress: Progress| {
        if progress.phase == phase && progress.done == progress.total {
            cancel.cancel();
        }
    };
    let control = Control {
        progress: &on_progress,
        cancel: &cancel,
    };
    let backup = &scenario.backup;
    let mut target = backup.open(path, Existing::Overwrite).unwrap();
    restore(&backup.repository, &backup.id, &mut target, &control).map(drop)
}

#[test]
fn cancel_on_the_last_event_before_the_tables_is_incomplete() {
    let scenario = Overwritten::new();
    scenario.reset();
    let result = cancel_at_the_end_of(Phase::Write, &scenario, &scenario.path);
    assert_incomplete(&scenario, &result, "last event");
}

#[test]
fn cancel_after_the_first_table_write_has_no_effect() {
    let scenario = many_chunks();
    for operation in BEFORE_TABLES..OPERATIONS {
        let (result, operations) = cancel_in_operation(&scenario, operation);

        result.unwrap();
        assert_eq!(operations, OPERATIONS);
        assert_eq!(scenario.state("cancelled too late"), State::Complete);
    }
}

/// How many files of the repository a restore opened.
struct Reads {
    /// `None` if the target was not discarded.
    before_discard: Option<usize>,
    total: usize,
}

/// Restores from a repository that cancels when a file is opened.
fn cancel_in_read(scenario: &Overwritten, path: &Path, read: usize) -> (Result<(), Error>, Reads) {
    let cancel = CancelToken::default();
    let reads = Arc::new(AtomicUsize::new(0));
    let (token, count) = (cancel.clone(), Arc::clone(&reads));
    let on_read = move || {
        if count.fetch_add(1, Ordering::SeqCst) == read {
            token.cancel();
        }
    };
    let repository = open_hooked(scenario.backup.root.path(), on_read);
    let opened = reads.load(Ordering::SeqCst);
    assert_eq!(opened, 1, "opening reads the configuration");
    let mut before_discard = None;
    let target = scenario.backup.open(path, Existing::Overwrite).unwrap();
    let mut target = HookedTarget::new(target, |_| {
        before_discard.get_or_insert_with(|| reads.load(Ordering::SeqCst));
    });
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &cancel,
    };
    let result = restore(&repository, &scenario.backup.id, &mut target, &control);
    let total = reads.load(Ordering::SeqCst);
    let reads = Reads {
        before_discard,
        total,
    };
    (result.map(drop), reads)
}

#[test]
fn cancel_during_checks_leaves_target_untouched() {
    const PARTITIONS: u64 = 40;
    let seed = seed();
    // Each has a region map, which is read during the checks.
    let partitions: Vec<_> = (1..=PARTITIONS).map(|it| noise(it, 4096)).collect();
    let scenario = Overwritten::of(Image::new(&partitions));
    let absent = scenario.absent();
    scenario.reset();
    let (result, reads) = cancel_in_read(&scenario, &scenario.path, usize::MAX);
    result.unwrap();
    let reads = reads.before_discard.unwrap();
    // The others are the configuration, the index and the manifest.
    let before_checks = reads - PARTITIONS as usize;

    scenario.reset();
    let expect_untouched = |result: Result<(), Error>, case: &str| {
        assert!(
            matches!(result, Err(Error::Cancelled)),
            "{case}: {result:?}"
        );
        assert_eq!(scenario.state(case), State::Untouched, "{case}");
        assert!(!absent.exists(), "{case}");
    };
    let mut points = random_points(seed, reads - 1);
    // The last one is noticed only after all checks.
    points.push(reads - 2);
    for point in points {
        // The first read is over before the restore begins.
        let read = point + 1;
        for path in [&scenario.path, &absent] {
            let (result, found) = cancel_in_read(&scenario, path, read);
            let case = format!("seed {seed}, in read {read}, {}", path.display());
            expect_untouched(result, &case);
            assert_eq!(found.before_discard, None, "{case}");
            assert_eq!(found.total, before_checks.max(read + 1), "{case}: goes on");
        }
    }
    for path in [&scenario.path, &absent] {
        let result = cancel_at_the_end_of(Phase::Check, &scenario, path);
        expect_untouched(result, "last event of the checks");
    }
}
