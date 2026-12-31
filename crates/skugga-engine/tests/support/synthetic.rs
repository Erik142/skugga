//! A disk of 4 GiB that takes no memory, for tests of memory limits.

use skugga_engine::Error;
use skugga_engine::source::Provenance;
use std::io;
use std::ops::Range;
use std::path::Path;

use skugga_engine::source::BlockSource;

use crate::gpt_builder::{Entry, GptImage, name};
use crate::images::{SECTOR, noise};

/// Size of the only partition.
pub const CONTENT_LEN: u64 = 4 << 30;
/// Space for the partition tables before and after the partition.
const MARGIN: u64 = 1 << 20;
const PARTITION: Range<u64> = MARGIN..MARGIN + CONTENT_LEN;
/// The size of the largest chunk, so that no chunk repeats a part of itself.
const BLOCK: usize = 4 << 20;
/// The size of the smallest chunk.
const STAMP_INTERVAL: usize = 64 << 10;

/// A disk with one partition of an unknown type, computed on demand. The partition repeats a
/// block of noise in which its own position is written at each multiple of [`STAMP_INTERVAL`].
pub struct Synthetic {
    tables: [(u64, Vec<u8>); 2],
    block: Vec<u8>,
}

impl Synthetic {
    pub fn new() -> Self {
        Self::repeating(noise(1, BLOCK))
    }

    /// Compresses at least 100 to 1. No chunk is zero.
    #[allow(dead_code, reason = "each test binary uses only a part")]
    pub fn compressible() -> Self {
        Self::repeating(vec![0x55; BLOCK])
    }

    fn repeating(block: Vec<u8>) -> Self {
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
            block,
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

    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        Provenance::IMAGE_FILE
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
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
