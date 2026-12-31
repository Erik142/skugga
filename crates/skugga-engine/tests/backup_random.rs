//! Backups of random disks (image-backup FR-01).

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
#[path = "support/probe.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod probe;
#[path = "support/stored_units.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_units;

use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use backup_content::StoredStream;
use backup_run::back_up;
use images::Image;
use ntfs_partition::{NtfsPartition, stamped};
use probe::Probe;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use skugga_engine::Error;
use skugga_engine::source::{BlockSource, MemorySource, Provenance};
use skugga_format::manifest::StreamContent;
use stored_units::Expected;

const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
const OTHER: [u8; 16] = [7; 16];
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
/// Keeps the test fast. Volumes with large clusters are larger, because they need a few.
const MAX_LEN: usize = 6 << 20;

/// Start and length, before they are fitted to the size of a volume.
type Piece = (Index, usize);

#[derive(Debug, Clone)]
enum Partition {
    Reserved,
    /// Its length in sectors.
    Unknown(usize),
    Ntfs(Volume),
}

#[derive(Debug, Clone)]
struct Volume {
    cluster_shift: u32,
    clusters: Index,
    tail_sectors: usize,
    dirty: bool,
    /// Whether clusters are used unless `changes` say otherwise.
    all_used: bool,
    changes: Vec<(Piece, bool)>,
    zero: Vec<Piece>,
}

fn piece() -> impl Strategy<Value = Piece> {
    (any::<Index>(), prop_oneof![1..4_usize, 1..5000_usize])
}

fn volume() -> impl Strategy<Value = Volume> {
    (
        9..=21_u32,
        any::<Index>(),
        0..40_usize,
        prop::bool::weighted(0.1),
        any::<bool>(),
        vec((piece(), any::<bool>()), 0..12),
        vec(piece(), 0..4),
    )
        .prop_map(
            |(cluster_shift, clusters, tail_sectors, dirty, all_used, changes, zero)| Volume {
                cluster_shift,
                clusters,
                tail_sectors,
                dirty,
                all_used,
                changes,
                zero,
            },
        )
}

fn partition() -> impl Strategy<Value = Partition> {
    prop_oneof![
        1 => Just(Partition::Reserved),
        1 => (1..3000_usize).prop_map(Partition::Unknown),
        5 => volume().prop_map(Partition::Ntfs),
    ]
}

/// The clusters of a piece that starts after the system files.
fn fitted((start, len): Piece, partition: &NtfsPartition) -> Range<usize> {
    let first = partition.metadata().end;
    let start = first + start.index(partition.clusters - first);
    start..(start + len).min(partition.clusters)
}

impl Volume {
    /// Returns the content and what the backup must hold of it.
    fn build(&self, sector_size: usize, chunk_size: usize) -> (Vec<u8>, Expected) {
        let mut partition = NtfsPartition {
            sector_size,
            cluster_size: sector_size.max(1 << self.cluster_shift),
            clusters: 1,
            tail: self.tail_sectors * sector_size,
            flags: self.dirty.into(),
        };
        // The number of clusters makes no difference for the size of `$Bitmap` up to 4096.
        let min = partition.metadata().end + 4;
        let max = (MAX_LEN / partition.cluster_size).max(min + 4);
        partition.clusters = min + self.clusters.index(max - min);

        let mut used = vec![self.all_used; partition.clusters];
        used[partition.metadata()].fill(true);
        for &(piece, value) in &self.changes {
            used[fitted(piece, &partition)].fill(value);
        }
        let bitmap = used.chunks(8).map(|bits| {
            let bits = bits.iter().rev();
            bits.fold(0, |byte, &used| byte << 1 | u8::from(used))
        });
        let zero: Vec<_> = self.zero.iter().map(|&it| fitted(it, &partition)).collect();
        let content = partition.build(bitmap.collect(), &zero);
        let expected = if self.dirty {
            Expected::all(&content.bytes, chunk_size)
        } else {
            Expected::new(
                &content.bytes,
                partition.cluster_size,
                &content.used,
                chunk_size,
            )
        };
        (content.bytes, expected)
    }
}

/// Type and content of a partition, and what the backup must hold of it.
fn build(
    partition: &Partition,
    sector_size: usize,
    chunk_size: usize,
) -> (([u8; 16], Vec<u8>), Option<Expected>) {
    match partition {
        Partition::Reserved => ((RESERVED, stamped(8 * sector_size)), None),
        Partition::Unknown(sectors) => {
            let content = stamped(sectors * sector_size);
            let expected = Expected::all(&content, chunk_size);
            ((OTHER, content), Some(expected))
        }
        Partition::Ntfs(volume) => {
            let (content, expected) = volume.build(sector_size, chunk_size);
            ((BASIC_DATA, content), Some(expected))
        }
    }
}

/// Lets the readers in one after the other.
struct OneAtATime(Mutex<()>, MemorySource);

impl BlockSource for OneAtATime {
    fn size(&self) -> u64 {
        self.1.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let _turn = self.0.lock().unwrap();
        self.1.read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        self.1.provenance()
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn random_layouts_back_up_correctly(
        sector_size in select(vec![512, 4096]),
        chunk_shift in 16..=22_u32,
        partitions in vec(partition(), 1..4),
    ) {
        let chunk_size = 1 << chunk_shift;
        let built = partitions.iter().map(|it| build(it, sector_size, chunk_size));
        let (contents, expected): (Vec<_>, Vec<_>) = built.unzip();
        let source = MemorySource::new(Image::with_types(sector_size, &contents).bytes);

        let (report, streams) = back_up(&source, chunk_size);

        prop_assert_eq!(streams.len(), expected.len());
        for (number, (stored, expected)) in streams.iter().zip(&expected).enumerate() {
            match expected {
                Some(expected) => expected.check(stored, &format!("partition {number}")),
                None => prop_assert_eq!(stored.stream.content, StreamContent::NotStored),
            }
        }
        let used = expected.iter().flatten().map(|expected| expected.used_bytes);
        prop_assert_eq!(report.used_bytes, used.sum::<u64>());
        let dirty = |it: &&Partition| matches!(it, Partition::Ntfs(volume) if volume.dirty);
        prop_assert_eq!(report.warnings.len(), partitions.iter().filter(dirty).count());
    }
    /// parallel-source-reads FR-06.
    #[test]
    fn result_is_independent_of_read_timing(
        chunk_shift in 16..=22_u32,
        partitions in vec(partition(), 1..4),
        seed in any::<u64>(),
    ) {
        let chunk_size = 1 << chunk_shift;
        let built = partitions.iter().map(|it| build(it, 512, chunk_size));
        let (contents, expected): (Vec<_>, Vec<_>) = built.unzip();
        let image = Image::with_types(512, &contents).bytes;
        let delayed = Probe::new(image.clone(), |range| {
            // Up to 2 ms, different for each position.
            let delay = (seed ^ range.start as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 53;
            thread::sleep(Duration::from_micros(delay));
            Ok(())
        });

        let (_, delayed) = back_up(&delayed, chunk_size);
        let (_, single) = back_up(&OneAtATime(Mutex::default(), MemorySource::new(image)), chunk_size);

        let map_ids = |streams: &[StoredStream]| -> Vec<_> {
            streams.iter().map(|stored| stored.stream.map_ids.clone()).collect()
        };
        prop_assert_eq!(map_ids(&delayed), map_ids(&single));
        for (number, expected) in expected.iter().enumerate() {
            let Some(expected) = expected else { continue };
            expected.check(&delayed[number], &format!("partition {number}, delayed"));
            expected.check(&single[number], &format!("partition {number}, one at a time"));
        }
    }
}
