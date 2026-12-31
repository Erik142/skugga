//! What a backup tells its caller while it runs (image-backup FR-11).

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

use skugga_engine::Error;
use skugga_engine::source::Provenance;
use std::cell::RefCell;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use backup_run::{new_repository, run_with};
use images::{Image, SECTOR, noise};
use ntfs_partition::NtfsPartition;
use skugga_engine::backup::Control;
use skugga_engine::progress::{Phase, Progress};
use skugga_engine::report::Report;
use skugga_engine::source::{BlockSource, MemorySource};
use skugga_repo::cancel::CancelToken;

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

/// Takes a while to read chunks.
struct Slow {
    inner: MemorySource,
    delay: Duration,
}

impl BlockSource for Slow {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if buf.len() >= CHUNK {
            thread::sleep(self.delay);
        }
        self.inner.read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        self.inner.check_unchanged()
    }

    fn provenance(&self) -> Provenance {
        self.inner.provenance()
    }

    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        self.inner.expect_outside(repository)
    }
}

/// The events of a first backup and when they arrived. None of them comes after the commit.
fn events(source: &dyn BlockSource) -> (Report, Vec<(Instant, Progress)>) {
    let (_directory, repository) = new_repository(CHUNK);
    let events = RefCell::new(Vec::new());
    let progress = |progress: Progress| {
        events.borrow_mut().push((Instant::now(), progress));
        assert!(repository.backups().unwrap().valid.is_empty());
    };
    let control = Control {
        progress: &progress,
        cancel: &CancelToken::default(),
    };
    let report = run_with(source, &repository, &control).unwrap();
    (report, events.into_inner())
}

#[test]
fn progress_is_monotonic_and_rate_limited() {
    // 64 requests of 16 chunks. Four of them at once take the time of one.
    const CHUNKS: usize = 1024;
    let source = Slow {
        inner: MemorySource::new(Image::new(&[noise(1, CHUNKS * CHUNK)]).bytes),
        delay: Duration::from_millis(100),
    };

    let (report, events) = events(&source);

    let total = (CHUNKS * CHUNK) as u64;
    for (_, event) in &events {
        assert_eq!((event.phase, event.total), (Phase::Store, total));
    }
    let is_rising = events.is_sorted_by(|(_, first), (_, second)| {
        first.done <= second.done && first.new_bytes <= second.new_bytes
    });
    assert!(is_rising, "{events:?}");
    let ((_, last), limited) = events.split_last().unwrap();
    assert_eq!((last.done, last.new_bytes), (total, report.new_raw_bytes));

    let duration = limited.last().unwrap().0 - limited[0].0;
    assert!(duration >= Duration::from_secs(1), "{duration:?}");
    // The first and the eleventh event are never in the same second.
    for window in limited.windows(11) {
        let elapsed = window[10].0 - window[0].0;
        assert!(elapsed >= Duration::from_secs(1), "{elapsed:?}");
    }
    // The limit does not hold back more than it has to: the source alone takes 1.6 s.
    assert!(limited.len() > 5, "{events:?}");
    let is_between = |event: &Progress| (1..total).contains(&event.done) && event.new_bytes > 0;
    assert!(limited.iter().any(|(_, event)| is_between(event)));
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
        let source = MemorySource::new(Image::with_types(SECTOR, &parts).bytes);

        let (report, events) = events(&source);

        let total = total as u64;
        assert!(events.iter().all(|(_, event)| event.total == total));
        let last = Progress {
            phase: Phase::Store,
            done: total,
            total,
            new_bytes: report.new_raw_bytes,
        };
        assert_eq!(events.last().unwrap().1, last);
        assert!(total == 0 || report.used_bytes < total, "no unused chunk");
    }
}
