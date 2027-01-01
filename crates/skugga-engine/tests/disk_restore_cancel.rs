//! Cancelled restores to a disk (disk-restore FR-13, FR-18, FR-19).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/fake_target_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_target_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "support/overwritten_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod overwritten_disk;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_disk;
#[path = "support/tables.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod tables;

use std::env;
use std::hash::{BuildHasher, RandomState};

use fake_target_disk::FakeTargetDisk;
use images::noise;
use overwritten_disk::{Overwritten, State, flushes};
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_repo::cancel::CancelToken;
use stored_disk::restore_from;

const CANCELS: usize = 20;
/// Repeats a run of the test.
const SEED: &str = "SKUGGA_CANCEL_SEED";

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

/// Restores over the old disk and cancels during an event, given by the number of those before it.
fn cancel_in_event(scenario: &Overwritten, event: usize) -> (Result<(), Error>, FakeTargetDisk) {
    let cancel = CancelToken::default();
    let token = cancel.clone();
    let mut disk = scenario.disk();
    disk.before = Box::new(move |events| {
        if events == event {
            token.cancel();
        }
    });
    let stored = &scenario.stored;
    let result = restore_from(&stored.repository, &stored.id, &mut disk, &cancel);
    (result.map(drop), disk)
}

#[track_caller]
fn expect_incomplete(
    scenario: &Overwritten,
    (result, disk): (Result<(), Error>, &FakeTargetDisk),
    case: &str,
) {
    assert!(
        matches!(&result, Err(Error::IncompleteTarget { source })
            if matches!(**source, Error::Cancelled)),
        "{case}: {result:?}"
    );
    assert_eq!(scenario.state(disk, case), State::NoTable, "{case}");
    assert!(!disk.is_online, "{case}");
}

#[test]
fn cancelled_disk_restore_is_incomplete() {
    let seed = seed();
    let scenario = Overwritten::new();
    let [erased, content, ..] = flushes(&scenario.events());
    // From the first write to the flush before the tables.
    let mut points = random_points(seed, content - 1);
    points.extend([0, content - 2]);
    for event in points.into_iter().map(|point| point + 1) {
        let case = format!("seed {seed}, in event {event} of {content}");

        let (result, disk) = cancel_in_event(&scenario, event);

        expect_incomplete(&scenario, (result, &disk), &case);
        // The erasure is always finished.
        assert_eq!(disk.events.len(), erased.max(event + 1), "{case}: goes on");
        scenario.repeat(disk, &case);
    }
}

/// The caller then learned that all content was written, but the tables were not.
#[test]
fn cancel_on_the_last_event_before_the_tables_leaves_an_incomplete_disk() {
    let scenario = Overwritten::new();
    let cancel = CancelToken::default();
    let on_progress = |progress: Progress| {
        if progress.phase == Phase::Write && progress.done == progress.total {
            cancel.cancel();
        }
    };
    let control = Control {
        progress: &on_progress,
        cancel: &cancel,
    };
    let mut disk = scenario.disk();
    let target = &mut disk;
    let to = DiskRestore {
        authorise: || Ok(target),
        overwrite: true,
        read_back: false,
        notice: &|_| {},
    };
    let stored = &scenario.stored;

    let result = restore_to_disk(&stored.repository, &stored.id, to, &control);

    expect_incomplete(&scenario, (result.map(drop), &disk), "last event");
}

#[test]
fn cancel_has_no_effect_on_the_tables() {
    let scenario = Overwritten::new();
    let all = scenario.events().len();
    let [_, content, ..] = flushes(&scenario.events());
    for event in content..all {
        let case = format!("in event {event} of {all}");

        let (result, disk) = cancel_in_event(&scenario, event);

        result.unwrap_or_else(|error| panic!("{case}: {error:?}"));
        assert_eq!(disk.events.len(), all, "{case}");
        assert_eq!(scenario.state(&disk, &case), State::Complete, "{case}");
    }
}
