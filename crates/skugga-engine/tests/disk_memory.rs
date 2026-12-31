//! Memory use of a backup of a disk through a snapshot (vss-backup NFR-01).
//!
//! Needs 1 GiB of temporary disk. What the C code of zstd allocates is not counted.

#[path = "../../skugga-repo/tests/support/counting_alloc.rs"]
mod counting_alloc;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_volume.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_volume;

use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use counting_alloc::{live_bytes, peak_bytes, reset_peak};
use gpt_builder::{Entry, GptImage, name};
use images::{SECTOR, noise};
use ntfs_builder::Boot;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, BitmapPiece, DiskBackup, DiskBackupOptions, DiskDescription, FailedWriter, HResult,
    SnapshotDevice, SnapshotProvider, SnapshotSession, SourceDisk, SystemClock, Volume,
    VolumeState,
};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_repo::cancel::CancelToken;
use skugga_repo::{CreateOptions, Repository};
use tempfile::TempDir;

const MAX_PEAK_BYTES: usize = 512 << 20;
const MAX_BYTES_PER_BLOB: usize = 64;

const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const CLUSTER: u64 = 512;
const CLUSTERS: u64 = VOLUME_LEN / CLUSTER;
/// Without the backup boot sector.
const VOLUME_LEN: u64 = 1 << 30;
const PARTITION_LEN: u64 = VOLUME_LEN + CLUSTER;
/// Space for the partition tables before and after the partition.
const MARGIN: u64 = 1 << 20;
const DISK_LEN: u64 = MARGIN + PARTITION_LEN + MARGIN - CLUSTER;
/// The size of the largest chunk, so that no chunk repeats a part of itself.
const BLOCK: usize = 4 << 20;
/// The size of the smallest chunk.
const STAMP_INTERVAL: usize = 64 << 10;

/// A disk with one NTFS volume, computed on demand, and its snapshot. All clusters are used.
struct Synthetic {
    tables: [(u64, Vec<u8>); 2],
    snapshot: Arc<Content>,
}

/// A block of noise again and again, in which its own position is written at each multiple of
/// [`STAMP_INTERVAL`]. On top are the boot sector and `$MFT`.
struct Content {
    block: Vec<u8>,
    metadata: Vec<(u64, Vec<u8>)>,
}

impl Synthetic {
    fn new() -> Self {
        let entry = Entry {
            type_guid: BASIC_DATA,
            guid: [2; 16],
            first_lba: MARGIN / CLUSTER,
            last_lba: (MARGIN + PARTITION_LEN) / CLUSTER - 1,
            attributes: 0,
            name: name("synthetic"),
        };
        let volume = ntfs_volume::Volume {
            boot: Boot {
                sectors_per_cluster: 1,
                total_sectors: CLUSTERS,
                ..Boot::DEFAULT
            },
            cluster_size: CLUSTER as usize,
            record_size: 1024,
            mft: vec![(4, 14)],
            bitmap: vec![(1024, CLUSTERS.div_ceil(8).div_ceil(CLUSTER))],
            log: vec![(4096, 400)],
            flags: 0,
        };
        Self {
            tables: GptImage::new(SECTOR, DISK_LEN / CLUSTER, vec![Some(entry)]).extents(),
            snapshot: Arc::new(Content {
                block: noise(1, BLOCK),
                metadata: volume.metadata(),
            }),
        }
    }
}

impl SourceDisk for Synthetic {
    fn describe(&self) -> Result<DiskDescription, Error> {
        Ok(DiskDescription {
            size: DISK_LEN,
            logical_sector_size: 512,
            physical_sector_size: 512,
            model: "Synthetic".into(),
            computer_name: "PC".into(),
            is_online: true,
            volumes: vec![Volume {
                name: "volume 1".into(),
                offset: MARGIN,
                len: PARTITION_LEN,
                is_ntfs: true,
                bitlocker: BitLocker::Off,
            }],
        })
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        buf.fill(0);
        for (start, bytes) in &self.tables {
            copy_overlap(*start, bytes, offset, buf);
        }
        Ok(())
    }

    fn expect_outside(&self, _: &[Volume], _: &Path) -> Result<(), Error> {
        Ok(())
    }
}

impl SnapshotProvider for Synthetic {
    fn session(&self) -> Box<dyn SnapshotSession> {
        Box::new(Session(Arc::clone(&self.snapshot)))
    }
}

struct Session(Arc<Content>);

impl SnapshotSession for Session {
    fn initialize(&mut self) -> Result<(), HResult> {
        Ok(())
    }

    fn gather_metadata(&mut self) -> Result<(), HResult> {
        Ok(())
    }

    fn start_set(&mut self) -> Result<(), HResult> {
        Ok(())
    }

    fn add_volumes(&mut self, _: &[Volume]) -> Result<(), HResult> {
        Ok(())
    }

    fn prepare(&mut self) -> Result<(), HResult> {
        Ok(())
    }

    fn failed_writers(&mut self) -> Result<Vec<FailedWriter>, HResult> {
        Ok(Vec::new())
    }

    fn create(&mut self) -> Result<(), HResult> {
        Ok(())
    }

    fn open(&mut self, _: &Volume) -> Result<Box<dyn SnapshotDevice>, HResult> {
        Ok(Box::new(Device(Arc::clone(&self.0))))
    }

    fn expect_present(&mut self, _: &Volume) -> Result<(), HResult> {
        Ok(())
    }

    fn complete(&mut self) -> Result<(), HResult> {
        Ok(())
    }
}

struct Device(Arc<Content>);

impl SnapshotDevice for Device {
    fn size(&self) -> u64 {
        PARTITION_LEN
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let position = offset as usize;
        let mut filled = 0;
        while filled < buf.len() {
            let block = &self.0.block[(position + filled) % BLOCK..];
            let len = block.len().min(buf.len() - filled);
            buf[filled..filled + len].copy_from_slice(&block[..len]);
            filled += len;
        }
        let first = position.next_multiple_of(STAMP_INTERVAL);
        for stamp in (first..position + buf.len()).step_by(STAMP_INTERVAL) {
            copy_overlap(stamp as u64, &stamp.to_le_bytes(), offset, buf);
        }
        for (start, bytes) in &self.0.metadata {
            copy_overlap(*start, bytes, offset, buf);
        }
        Ok(())
    }

    fn volume_state(&self) -> io::Result<VolumeState> {
        Ok(VolumeState {
            cluster_size: CLUSTER as u32,
            cluster_count: CLUSTERS,
            is_dirty: false,
        })
    }

    fn bitmap(&self, first_cluster: u64, max_len: usize) -> io::Result<BitmapPiece> {
        let whole = CLUSTERS.div_ceil(8) as usize;
        assert!(max_len < whole, "the whole bitmap at once");
        let clusters_left = CLUSTERS - first_cluster;
        Ok(BitmapPiece {
            first_cluster,
            clusters_left,
            bits: vec![0xFF; max_len.min(clusters_left.div_ceil(8) as usize)],
        })
    }
}

/// Copies the part of `bytes` that `buf` covers. Both positions are in the same source.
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
fn back_up(disk: &Synthetic, chunk_size: usize, workers: usize) -> Report {
    let directory = TempDir::new().unwrap();
    let options = CreateOptions {
        chunk_size: chunk_size as u32,
        ..CreateOptions::default()
    };
    let backup = DiskBackup {
        disk,
        snapshots: disk,
        repository: &Repository::create(directory.path(), &options).unwrap(),
        options: &DiskBackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
        notice: &|_| {},
        clock: &SystemClock,
    };
    backup.run(NonZeroUsize::new(workers).unwrap()).unwrap()
}

/// The volume is twice as large as the limit.
#[test]
fn disk_backup_memory_is_bounded() {
    let disk = Synthetic::new();
    for (chunk_size, workers) in [(4 << 20, 16), (64 << 10, 1000)] {
        let case = format!("{} KiB chunks, {workers} workers", chunk_size >> 10);
        let started = Instant::now();
        let before = live_bytes();
        reset_peak();
        let report = back_up(&disk, chunk_size, workers);
        let peak = peak_bytes() - before;
        println!("{case}: peak {peak} bytes, {:.2?}", started.elapsed());

        assert_eq!(report.warnings, [], "{case}");
        assert_eq!(report.used_bytes, PARTITION_LEN, "{case}");
        let chunks = (PARTITION_LEN as usize).div_ceil(chunk_size);
        assert_eq!(report.new_chunks, chunks as u64, "{case}: not distinct");
        assert!(report.new_stored_bytes >= VOLUME_LEN, "{case}: compressed");
        let max_peak = MAX_PEAK_BYTES + chunks * MAX_BYTES_PER_BLOB;
        assert!(peak <= max_peak, "{case}: {peak}");
        // Less would mean that the content is not even in memory.
        assert!(peak > 64 << 20, "{case}: {peak}");
    }
}
