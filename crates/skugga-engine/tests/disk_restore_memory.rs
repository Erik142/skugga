//! Memory use of a restore to a disk (disk-restore NFR-01).
//!
//! Needs 4 GiB of temporary disk. What the C code of zstd allocates is not counted.

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-repo/tests/support/counting_alloc.rs"]
mod counting_alloc;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/synthetic.rs"]
mod synthetic;

use std::cell::Cell;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use backup_run::{new_repository, run};
use counting_alloc::{live_bytes, peak_bytes, reset_peak};
use images::SECTOR;
use skugga_engine::backup::Control;
use skugga_engine::progress::Progress;
use skugga_engine::restore::{DiskRestore, restore_to_disk};
use skugga_engine::source::BlockSource;
use skugga_engine::target_disk::{DiskError, TargetDescription, TargetDisk};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use synthetic::{CONTENT_LEN, Synthetic};

const MAX_PEAK_BYTES: usize = 512 << 20;
const MAX_BYTES_PER_BLOB: usize = 64;
/// Before and after the partition of a [`Synthetic`] disk.
const TABLE_AREA: u64 = 1 << 20;
/// How long the first write of content takes. Meanwhile, everything that can be read ahead is.
const STALL: Duration = Duration::from_secs(2);

/// A disk that keeps nothing. It reads as the source that is restored to it, with zeros outside the
/// partition, which is what it holds before the tables are written.
struct Computed<'a> {
    source: &'a Synthetic,
    stalled: bool,
    written: u64,
    read: Cell<u64>,
}

impl TargetDisk for &mut Computed<'_> {
    fn describe(&self) -> TargetDescription {
        TargetDescription {
            number: 7,
            model: "computed".into(),
            serial_number: None,
            len: self.source.size(),
            sector_size: SECTOR as u32,
            was_online: false,
        }
    }

    fn take_offline(&mut self) -> Result<(), DiskError> {
        Ok(())
    }

    fn bring_online(&mut self) -> Result<(), DiskError> {
        Ok(())
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.read.set(self.read.get() + buf.len() as u64);
        if (TABLE_AREA..self.source.size() - TABLE_AREA).contains(&offset) {
            return self.source.read_at(offset, buf);
        }
        buf.fill(0);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<(), DiskError> {
        if offset >= TABLE_AREA && !self.stalled {
            self.stalled = true;
            thread::sleep(STALL);
        }
        self.written += bytes.len() as u64;
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Restores, and returns the peak of the heap during that.
fn peak_of_restore(
    repository: &Repository,
    backup: &ObjectId,
    disk: &mut Computed<'_>,
    read_back: bool,
) -> usize {
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    let to = DiskRestore {
        authorise: || Ok(disk),
        overwrite: true,
        read_back,
        notice: &|_| {},
    };
    let before = live_bytes();
    reset_peak();
    let report = restore_to_disk(repository, backup, to, &control).unwrap();
    let peak = peak_bytes() - before;
    assert_eq!(report.read_back, read_back);
    peak
}

fn expect_bounded(source: &Synthetic, chunk_size: usize, case: &str) {
    let (_directory, repository) = new_repository(chunk_size);
    let backup = run(source, &repository).unwrap();
    let chunks = CONTENT_LEN as usize / chunk_size;
    assert_eq!(backup.new_chunks, chunks as u64, "{case}: not distinct");
    for read_back in [false, true] {
        let case = format!("{case}, read back: {read_back}");
        let mut disk = Computed {
            source,
            stalled: false,
            written: 0,
            read: Cell::new(0),
        };

        let started = Instant::now();
        let peak = peak_of_restore(&repository, &backup.backup_id, &mut disk, read_back);
        println!("{case}: peak {peak} bytes, {:.2?}", started.elapsed());

        assert!(disk.written > CONTENT_LEN, "{case}: {}", disk.written);
        // Besides what is examined before.
        let all_read = disk.read.get() > CONTENT_LEN;
        assert_eq!(all_read, read_back, "{case}: {}", disk.read.get());
        let max_peak = MAX_PEAK_BYTES + chunks * MAX_BYTES_PER_BLOB;
        assert!(peak <= max_peak, "{case}: {peak}");
        // At least one chunk was in memory, so the allocator did count.
        assert!(peak >= chunk_size, "{case}: {peak}");
    }
}

/// The partition is eight times as large as the limit.
#[test]
fn disk_restore_memory_is_bounded() {
    // The most chunks, and the largest ones that do not compress.
    let cases = [
        (
            Synthetic::compressible(),
            64 << 10,
            "compressible, 64 KiB chunks",
        ),
        (Synthetic::new(), 4 << 20, "noise, 4096 KiB chunks"),
    ];
    for (source, chunk_size, case) in cases {
        expect_bounded(&source, chunk_size, case);
    }
}
