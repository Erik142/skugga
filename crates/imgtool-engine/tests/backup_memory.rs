//! Memory use of a backup (image-backup NFR-01).
//!
//! Needs 4 GiB of temporary disk. What the C code of zstd allocates is not counted.

#[path = "../../imgtool-repo/tests/support/counting_alloc.rs"]
mod counting_alloc;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/synthetic.rs"]
mod synthetic;

use std::num::NonZeroUsize;
use std::time::Instant;

use counting_alloc::{live_bytes, peak_bytes, reset_peak};
use imgtool_engine::backup::{Backup, BackupOptions, Control};
use imgtool_engine::progress::Progress;
use imgtool_engine::report::Report;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::{CreateOptions, Repository};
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
    // The last row asks for more threads than there is memory for.
    for (chunk_size, workers) in [(256 << 10, 16), (4 << 20, 16), (4 << 20, 256)] {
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
        // The buffers for reading take 32 chunks, or 40 in the last row. Only compressed chunks
        // on their way to the writer can add this much.
        assert!(peak > 48 * chunk_size, "{case}: {peak}");
    }
}
