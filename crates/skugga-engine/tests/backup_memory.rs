//! Memory use of a backup (image-backup NFR-01).
//!
//! Needs 4 GiB of temporary disk. What the C code of zstd allocates is not counted.

#[path = "../../skugga-repo/tests/support/counting_alloc.rs"]
mod counting_alloc;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/synthetic.rs"]
mod synthetic;

use std::num::NonZeroUsize;
use std::time::Instant;

use counting_alloc::{live_bytes, peak_bytes, reset_peak};
use skugga_engine::backup::{Backup, BackupOptions, Control};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_repo::cancel::CancelToken;
use skugga_repo::{CreateOptions, Repository};
use synthetic::{CONTENT_LEN, Synthetic};
use tempfile::TempDir;

const MAX_PEAK_BYTES: usize = 512 << 20;
const MAX_BYTES_PER_BLOB: usize = 64;

/// Backs up into a new repository, which is removed afterwards.
fn back_up(source: &Synthetic, chunk_size: usize, workers: usize) -> Report {
    let directory = TempDir::new().unwrap();
    let options = CreateOptions {
        chunk_size: chunk_size as u32,
        ..CreateOptions::default()
    };
    let backup = Backup {
        source,
        repository: &Repository::create(directory.path(), &options).unwrap(),
        options: &BackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
    };
    backup.run(NonZeroUsize::new(workers).unwrap()).unwrap()
}

#[test]
fn backup_memory_is_bounded() {
    let source = Synthetic::new();
    // Chunk size, workers, and how many buffers for requests they have. The last two rows ask for
    // more threads than there is memory for.
    for (chunk_size, workers, buffers) in [
        (256 << 10, 16, 36),
        (4 << 20, 16, 36),
        (4 << 20, 256, 42),
        (64 << 10, 1000, 228),
    ] {
        let case = format!("{} KiB chunks, {workers} workers", chunk_size >> 10);
        let started = Instant::now();
        let before = live_bytes();
        reset_peak();
        let report = back_up(&source, chunk_size, workers);
        let peak = peak_bytes() - before;
        println!("{case}: peak {peak} bytes, {:.2?}", started.elapsed());

        let chunks = CONTENT_LEN as usize / chunk_size;
        assert_eq!(report.new_chunks, chunks as u64, "{case}: not distinct");
        assert!(report.new_stored_bytes >= CONTENT_LEN, "{case}: compressed");
        let max_peak = MAX_PEAK_BYTES + chunks * MAX_BYTES_PER_BLOB;
        assert!(peak <= max_peak, "{case}: {peak}");
        // Only compressed chunks on their way to the writer can add this much to the buffers.
        let min_peak = buffers * chunk_size.max(1 << 20) + 16 * chunk_size;
        assert!(peak > min_peak, "{case}: {peak}");
    }
}
