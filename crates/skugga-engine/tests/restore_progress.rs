//! What a restore tells its caller while it runs (image-restore FR-20).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/hooked.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod hooked;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/layout.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod layout;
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
#[path = "support/watched.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod watched;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use backup_run::{new_repository, run};
use hooked::{HookedTarget, open_hooked};
use images::{Image, SECTOR, noise};
use layout::Layout;
use ntfs_partition::NtfsPartition;
use skugga_engine::backup::Control;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::restore::restore;
use skugga_engine::source::MemorySource;
use skugga_engine::target_file::{Existing, TargetFile};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
const OTHER: [u8; 16] = [7; 16];
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
/// Most of its chunks are unused.
const NTFS: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 1000,
    tail: 3 * SECTOR,
    flags: 0,
};

/// The events of restoring an image and when they arrived. Opening a file of the repository
/// takes at least `delay`.
fn events(image: Image, delay: Duration) -> Vec<(Instant, Progress)> {
    let (root, repository) = new_repository(CHUNK);
    let report = run(&MemorySource::new(image.bytes), &repository).unwrap();
    let repository = open_hooked(root.path(), move || thread::sleep(delay));
    let targets = TempDir::new().unwrap();
    let path = targets.path().join("restored.img");
    let mut target = TargetFile::open(&path, root.path(), Existing::Refuse).unwrap();

    let events = RefCell::new(Vec::new());
    let progress = |progress: Progress| {
        events.borrow_mut().push((Instant::now(), progress));
        // The checks are over before the target is created.
        assert_eq!(path.exists(), progress.phase == Phase::Write);
    };
    let control = Control {
        progress: &progress,
        cancel: &CancelToken::default(),
    };
    restore(&repository, &report.backup_id, &mut target, &control).unwrap();
    events.into_inner()
}

/// Splits the events into those of both phases, of which there are no others.
fn phases(events: &[(Instant, Progress)]) -> [&[(Instant, Progress)]; 2] {
    let checks = events.partition_point(|(_, event)| event.phase == Phase::Check);
    let (checks, writes) = events.split_at(checks);
    assert!(writes.iter().all(|(_, event)| event.phase == Phase::Write));
    [checks, writes]
}

#[test]
fn progress_is_monotonic_and_rate_limited() {
    const PARTITIONS: u64 = 110;
    let partitions: Vec<_> = (0..PARTITIONS).map(|it| noise(it, CHUNK)).collect();

    let events = events(Image::new(&partitions), Duration::from_millis(10));

    let total = PARTITIONS * CHUNK as u64;
    let mut limited = Vec::new();
    for phase in phases(&events) {
        let is_rising = phase.is_sorted_by_key(|(_, event)| event.done);
        assert!(is_rising, "{phase:?}");
        assert!(
            phase
                .iter()
                .all(|(_, event)| (event.total, event.new_bytes) == (total, 0))
        );
        let ((_, last), others) = phase.split_last().unwrap();
        assert_eq!(last.done, total);
        // The limit does not hold back more than it has to: each phase opens 110 files or more.
        assert!(others.len() > 5, "{phase:?}");
        let is_between = |event: &Progress| (1..total).contains(&event.done);
        assert!(others.iter().any(|(_, event)| is_between(event)));
        limited.extend(others.iter().map(|(time, _)| *time));
    }
    // The first and the eleventh event are never in the same second, not even if a new phase
    // begins between them.
    assert!(limited.len() > 11, "{events:?}");
    for window in limited.windows(11) {
        let elapsed = window[10] - window[0];
        assert!(elapsed >= Duration::from_secs(1), "{elapsed:?}");
    }
}

/// Unused chunks count as done, but what is not stored at all is not part of the total.
#[test]
fn progress_total_is_the_size_of_all_stored_partitions() {
    let unknown = 3 * CHUNK + SECTOR;
    let reserved = || (RESERVED, noise(2, 5 * CHUNK));
    let ntfs = NTFS.build(Vec::new(), &[]);
    let cases = [
        (
            vec![
                (OTHER, noise(1, unknown)),
                reserved(),
                (BASIC_DATA, ntfs.bytes),
            ],
            unknown + NTFS.len(),
        ),
        (vec![reserved()], 0),
    ];
    for (parts, total) in cases {
        let events = events(Image::with_types(SECTOR, &parts), Duration::ZERO);

        let total = total as u64;
        assert!(events.iter().all(|(_, event)| event.total == total));
        for (phase, events) in [Phase::Check, Phase::Write]
            .into_iter()
            .zip(phases(&events))
        {
            let last = Progress {
                phase,
                done: total,
                total,
                new_bytes: 0,
            };
            assert_eq!(events.last().unwrap().1, last);
        }
    }
}

/// 20 partitions, and so two windows. Each has chunks of all kinds.
fn all_kinds() -> Image {
    let content = |seed| [&noise(seed, CHUNK)[..], &[0; CHUNK], &noise(1, CHUNK)].concat();
    let partitions = (0..20).map(|number| match number {
        3 | 18 => (BASIC_DATA, NTFS.build(Vec::new(), &[]).bytes),
        _ => (OTHER, content(number + 2)),
    });
    Image::with_types(SECTOR, &partitions.collect::<Vec<_>>())
}

/// The events of writing a backup, each with the number of chunks written before it.
fn write_events(root: &Path, repository: &Repository, id: &ObjectId) -> Vec<(usize, Progress)> {
    let targets = TempDir::new().unwrap();
    let path = targets.path().join("restored.img");
    let target = TargetFile::open(&path, root, Existing::Refuse).unwrap();
    let written = Cell::new(0);
    let mut target = HookedTarget::new(target, |operations| {
        // The first operation prepares the target, and the last one before this may be a chunk.
        written.set(operations);
        // Events come at most every 100 ms.
        thread::sleep(Duration::from_millis(20));
    });
    let events = RefCell::new(Vec::new());
    let progress = |progress: Progress| events.borrow_mut().push((written.get(), progress));
    let control = Control {
        progress: &progress,
        cancel: &CancelToken::default(),
    };
    restore(repository, id, &mut target, &control).unwrap();
    let mut events = events.into_inner();
    events.retain(|it| it.1.phase == Phase::Write);
    events
}

/// Unused chunks of a window count when it starts, all others when they are written.
#[test]
fn progress_counts_only_what_was_written() {
    let (root, repository) = new_repository(CHUNK);
    let backup = run(&MemorySource::new(all_kinds().bytes), &repository).unwrap();
    let layout = Layout::of(&repository, &backup.backup_id);
    let data = layout.data.iter().map(|it| (it.window, it.place));
    let mut chunks: Vec<_> = layout.zeros.iter().copied().chain(data).collect();
    // Within a window, the zero chunks come first.
    chunks.sort_by_key(|it| it.0);
    let unused = |last| {
        let started = layout.unused.iter().filter(move |it| it.0 <= last);
        started.map(|it| it.1.len()).sum::<u64>()
    };
    assert!(0 < unused(0) && unused(0) < unused(1));

    let events = write_events(root.path(), &repository, &backup.backup_id);

    assert!(events.len() > 5, "{events:?}");
    assert!(events.is_sorted_by_key(|it| it.1.done), "{events:?}");
    for (written, progress) in &events {
        // The last event follows the flush.
        let written = chunks.len().min(*written);
        let window = chunks.get(written).map_or(1, |next| next.0);
        let max = chunks[..written].iter().map(|it| it.1.len()).sum::<u64>() + unused(window);
        assert!(progress.done <= max, "{progress:?}, {max}");
    }
    let last = events.last().unwrap().1;
    assert_eq!(last.done, last.total);
}
