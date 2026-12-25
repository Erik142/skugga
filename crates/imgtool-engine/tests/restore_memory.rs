//! Memory use of a restore (image-restore NFR-01).
//!
//! Needs 4 GiB of temporary disk. What the C code of zstd allocates is not counted.

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-repo/tests/support/counting_alloc.rs"]
mod counting_alloc;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/restore_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restore_run;
#[path = "support/synthetic.rs"]
mod synthetic;

use std::io;
use std::path::Path;
use std::time::Instant;

use backup_run::{new_repository, run};
use counting_alloc::{live_bytes, peak_bytes, reset_peak};
use imgtool_engine::Error;
use imgtool_engine::target::{BlockTarget, DiskGeometry};
use restore_run::restore_quietly;
use synthetic::{CONTENT_LEN, Synthetic};

const MAX_PEAK_BYTES: usize = 512 << 20;
const MAX_BYTES_PER_BLOB: usize = 64;

/// Counts what it gets, but does not keep it.
#[derive(Default)]
struct Counting {
    written: u64,
}

impl BlockTarget for Counting {
    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }

    fn prepare(&mut self, _: DiskGeometry) -> Result<(), Error> {
        Ok(())
    }

    fn write_at(&mut self, _: u64, bytes: &[u8]) -> io::Result<()> {
        self.written += bytes.len() as u64;
        Ok(())
    }

    fn write_zeros(&mut self, _: u64, _: u64) -> io::Result<()> {
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn restore_memory_is_bounded() {
    for chunk_size in [256 << 10, 4 << 20] {
        let case = format!("{} KiB chunks", chunk_size >> 10);
        let (_directory, repository) = new_repository(chunk_size);
        let backup = run(&Synthetic::new(), &repository).unwrap();
        let chunks = CONTENT_LEN as usize / chunk_size;
        assert_eq!(backup.new_chunks, chunks as u64, "{case}: not distinct");
        let mut target = Counting::default();

        let started = Instant::now();
        let before = live_bytes();
        reset_peak();
        let report = restore_quietly(&repository, &backup.backup_id, &mut target).unwrap();
        let peak = peak_bytes() - before;
        println!("{case}: peak {peak} bytes, {:.2?}", started.elapsed());

        assert!(target.written > CONTENT_LEN, "{case}: {}", target.written);
        assert_eq!(report.written_bytes, target.written, "{case}");
        let max_peak = MAX_PEAK_BYTES + chunks * MAX_BYTES_PER_BLOB;
        assert!(peak <= max_peak, "{case}: {peak}");
        // At least one chunk was in memory, so the allocator did count.
        assert!(peak >= chunk_size, "{case}: {peak}");
    }
}
