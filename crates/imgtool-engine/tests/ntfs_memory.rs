//! Memory use of reading NTFS allocation (disk-layout NFR-01).

#[path = "../../imgtool-repo/tests/support/counting_alloc.rs"]
mod counting_alloc;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;

use imgtool_engine::Error;
use imgtool_engine::source::Provenance;
use std::io;
use std::path::Path;
use std::time::Instant;

use counting_alloc::{live_bytes, peak_bytes, reset_peak};
use imgtool_engine::probe::Allocation;
use imgtool_engine::source::BlockSource;
use imgtool_format::gpt::SectorSize;
use ntfs_builder::Boot;
use ntfs_volume::{Run, Volume};

const MAX_PEAK_BYTES: usize = 4 << 20;
const CLUSTER_SIZE: u64 = 4096;
const VOLUME_LEN: u64 = 64 << 40;
const PARTITION_LEN: u64 = VOLUME_LEN + 512;
/// What one region map covers with the largest chunks.
const WINDOW: u64 = 4 << 30;

/// `$Bitmap` is 2 GiB: 512 runs of 4 MiB, not in order and with gaps between them.
const RUNS: u64 = 512;
const RUN_CLUSTERS: u64 = 1024;
const BITMAP_START: u64 = 1 << 20;
/// The content of `$Bitmap` changes at every multiple of this.
const BLOCK: usize = 64 << 10;

fn bitmap_run(index: u64) -> Run {
    let place = index * 181 % RUNS;
    (BITMAP_START + place * 2 * RUN_CLUSTERS, RUN_CLUSTERS)
}

/// The first blocks of `$Bitmap`, which describe the system clusters. All their bits are set.
const MARKED_BLOCKS: u64 = 4;

/// The content of `$Bitmap` in the block at this offset in the volume.
fn block_content(offset: u64) -> u8 {
    let block = offset / BLOCK as u64;
    if block - BITMAP_START * CLUSTER_SIZE / (BLOCK as u64) < MARKED_BLOCKS {
        return 0xFF;
    }
    (block * 31 % 251) as u8
}

/// `$LogFile` is empty and has 64 MiB, the largest size that Windows chooses itself.
const LOG: Run = (1024, 16_384);

/// The volume, computed on demand.
struct Synthetic {
    metadata: Vec<(u64, Vec<u8>)>,
}

impl BlockSource for Synthetic {
    fn size(&self) -> u64 {
        PARTITION_LEN
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset >= BITMAP_START * CLUSTER_SIZE {
            fill_bitmap(offset, buf);
            return Ok(());
        }
        let (log_start, log_len) = LOG;
        if (log_start..log_start + log_len).contains(&(offset / CLUSTER_SIZE)) {
            buf.fill(0xFF);
            return Ok(());
        }
        let found = self
            .metadata
            .iter()
            .find_map(|(start, bytes)| {
                let skip = offset.checked_sub(*start)? as usize;
                bytes.get(skip..skip + buf.len())
            })
            .unwrap_or_else(|| panic!("unexpected read of {} bytes at {offset}", buf.len()));
        buf.copy_from_slice(found);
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

fn fill_bitmap(mut offset: u64, mut buf: &mut [u8]) {
    while !buf.is_empty() {
        let left = BLOCK - offset as usize % BLOCK;
        let (block, rest) = buf.split_at_mut(left.min(buf.len()));
        block.fill(block_content(offset));
        offset += block.len() as u64;
        buf = rest;
    }
}

fn synthetic() -> Synthetic {
    let volume = Volume {
        boot: Boot {
            clusters_per_record: -12,
            total_sectors: VOLUME_LEN / 512,
            ..Boot::DEFAULT
        },
        cluster_size: CLUSTER_SIZE as usize,
        record_size: 4096,
        mft: vec![(4, 7)],
        bitmap: (0..RUNS).map(bitmap_run).collect(),
        log: vec![LOG],
        flags: 0,
    };
    let marked = MARKED_BLOCKS * BLOCK as u64 * 8;
    assert!(volume.system_clusters().iter().all(|&at| at < marked));
    let mut metadata = volume.metadata();
    // The marks of a RAID or LVM member are looked for behind the boot sector.
    let (_, boot) = metadata.iter_mut().find(|(start, _)| *start == 0).unwrap();
    boot.resize(8192, 0);
    Synthetic { metadata }
}

#[test]
fn allocation_memory_is_bounded() {
    let source = synthetic();
    let mut expected = vec![0; BLOCK];

    let started = Instant::now();
    let before = live_bytes();
    reset_peak();
    let Allocation::Used(used) =
        Allocation::read(&source, 0..PARTITION_LEN, SectorSize::B512).unwrap()
    else {
        panic!("all used");
    };
    let mut bitmap_bytes = 0;
    for start in (0..VOLUME_LEN).step_by(WINDOW as usize) {
        let window = used.within(&source, start..start + WINDOW).unwrap();
        for block in window.chunks(BLOCK) {
            let run_bytes = RUN_CLUSTERS * CLUSTER_SIZE;
            let (first, _) = bitmap_run(bitmap_bytes / run_bytes);
            expected.fill(block_content(
                first * CLUSTER_SIZE + bitmap_bytes % run_bytes,
            ));
            assert!(block == expected, "bitmap byte {bitmap_bytes}");
            bitmap_bytes += block.len() as u64;
        }
    }
    let last = used.within(&source, VOLUME_LEN..PARTITION_LEN).unwrap();
    let peak = peak_bytes() - before;
    println!("peak {peak} bytes, {:.2?}", started.elapsed());

    assert_eq!(bitmap_bytes, 2 << 30);
    assert_eq!(last, [1]);
    assert!(peak <= MAX_PEAK_BYTES, "{peak}");
    // Less would mean that a window is not even in memory.
    assert!(peak >= (WINDOW / CLUSTER_SIZE / 8) as usize, "{peak}");
}
