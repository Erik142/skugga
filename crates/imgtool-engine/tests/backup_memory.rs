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

use std::io;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::time::Instant;

use counting_alloc::{live_bytes, peak_bytes, reset_peak};
use gpt_builder::{Entry, GptImage, name};
use images::{SECTOR, noise};
use imgtool_engine::backup::{Backup, BackupOptions, Control};
use imgtool_engine::progress::Progress;
use imgtool_engine::report::Report;
use imgtool_engine::source::BlockSource;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::{CreateOptions, Repository};
use tempfile::TempDir;

const MAX_PEAK_BYTES: usize = 512 << 20;
const MAX_BYTES_PER_BLOB: usize = 64;

const CONTENT_LEN: u64 = 4 << 30;
/// Space for the partition tables before and after the partition.
const MARGIN: u64 = 1 << 20;
const PARTITION: Range<u64> = MARGIN..MARGIN + CONTENT_LEN;
/// The size of the largest chunk, so that no chunk repeats a part of itself.
const BLOCK: usize = 4 << 20;
/// The size of the smallest chunk.
const STAMP_INTERVAL: usize = 64 << 10;

/// A disk with one partition of an unknown type, computed on demand. The partition repeats a
/// block of noise in which its own position is written at each multiple of [`STAMP_INTERVAL`].
struct Synthetic {
    tables: [(u64, Vec<u8>); 2],
    block: Vec<u8>,
}

impl Synthetic {
    fn new() -> Self {
        let sector = SECTOR as u64;
        let entry = Entry {
            type_guid: [1; 16],
            guid: [2; 16],
            first_lba: PARTITION.start / sector,
            last_lba: PARTITION.end / sector - 1,
            attributes: 0,
            name: name("synthetic"),
        };
        let sectors = (PARTITION.end + MARGIN) / sector;
        Self {
            tables: GptImage::new(SECTOR, sectors, vec![Some(entry)]).extents(),
            block: noise(1, BLOCK),
        }
    }

    /// `position` is in the partition and a multiple of the sector size.
    fn read_partition(&self, position: usize, buf: &mut [u8]) {
        let mut filled = 0;
        while filled < buf.len() {
            let block = &self.block[(position + filled) % BLOCK..];
            let len = block.len().min(buf.len() - filled);
            buf[filled..filled + len].copy_from_slice(&block[..len]);
            filled += len;
        }
        let first = position.next_multiple_of(STAMP_INTERVAL);
        for stamp in (first..position + buf.len()).step_by(STAMP_INTERVAL) {
            buf[stamp - position..][..8].copy_from_slice(&stamp.to_le_bytes());
        }
    }
}

impl BlockSource for Synthetic {
    fn size(&self) -> u64 {
        PARTITION.end + MARGIN
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if PARTITION.contains(&offset) {
            self.read_partition((offset - PARTITION.start) as usize, buf);
            return Ok(());
        }
        buf.fill(0);
        for (start, bytes) in &self.tables {
            copy_overlap(*start, bytes, offset, buf);
        }
        Ok(())
    }
}

/// Copies the part of `bytes` that `buf` covers. Both positions are in the source.
fn copy_overlap(bytes_start: u64, bytes: &[u8], buf_start: u64, buf: &mut [u8]) {
    let start = bytes_start.max(buf_start);
    let end = (bytes_start + bytes.len() as u64).min(buf_start + buf.len() as u64);
    if start < end {
        let len = (end - start) as usize;
        let part = &bytes[(start - bytes_start) as usize..][..len];
        buf[(start - buf_start) as usize..][..len].copy_from_slice(part);
    }
}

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
