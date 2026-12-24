//! Used clusters of NTFS volumes (disk-layout FR-07 to FR-09, FR-12).

#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;

use std::fs;
use std::io;
use std::ops::Range;
use std::path::Path;

use imgtool_engine::Error;
use imgtool_engine::probe::{Allocation, FileSystem, UsedClusters};
use imgtool_engine::source::{BlockSource, MemorySource};
use ntfs_builder::Boot;
use ntfs_volume::Volume;

/// Where test-built volumes lie in their image.
const START: usize = 1 << 20;

fn fixture(file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/ntfs")
        .join(file);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The value after `key=` in the record that the ntfs tools left for `name`.
fn recorded(name: &str, key: &str) -> String {
    let record = String::from_utf8(fixture(&format!("{name}.txt"))).unwrap();
    record
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("{name}: no {key}"))
        .to_owned()
}

fn bit(bitmap: &[u8], index: usize) -> bool {
    bitmap[index / 8] >> (index % 8) & 1 != 0
}

fn used_clusters(source: &dyn BlockSource, partition: Range<u64>) -> UsedClusters {
    match Allocation::read(source, partition).unwrap() {
        Allocation::Used(used) => used,
        Allocation::AllUsed { reason } => panic!("all used: {reason}"),
    }
}

#[test]
fn ntfs_used_clusters_match_reference() {
    for name in [
        "f1-clusters-512",
        "f2-clusters-4k",
        "f3-clusters-64k",
        "f4-fragmented",
        "f5-full",
        "f6-compressed",
    ] {
        let image = zstd::decode_all(&fixture(&format!("{name}.img.zst"))[..]).unwrap();
        let reference = fixture(&format!("{name}.bitmap"));
        let cluster_size: u32 = recorded(name, "cluster_size").parse().unwrap();
        let clusters: usize = recorded(name, "cluster_count").parse().unwrap();
        let serial_number = u64::from_str_radix(&recorded(name, "serial_number"), 16).unwrap();
        let partition = 0..image.len() as u64;
        let source = MemorySource::new(image);

        let FileSystem::Ntfs(boot) = FileSystem::probe(&source, partition.clone()).unwrap() else {
            panic!("{name}: not NTFS");
        };
        assert_eq!(boot.cluster_size, cluster_size, "{name}");
        assert_eq!(boot.serial_number, serial_number, "{name}");

        let used = used_clusters(&source, partition.clone())
            .within(&source, partition)
            .unwrap();
        let differing: Vec<_> = (0..clusters)
            .filter(|&cluster| bit(&used, cluster) != bit(&reference, cluster))
            .collect();
        assert_eq!(differing, [0; 0], "{name}");
        // The backup boot sector.
        assert!(bit(&used, clusters), "{name}");
    }
}

/// A volume of 4 KiB clusters whose `$Bitmap` has only zeros, in an image that is not zero
/// outside the volume. `$MFT` is in clusters 4 and 5, `$Bitmap` in cluster 7.
fn empty_volume(total_sectors: u64, partition_len: usize) -> MemorySource {
    let volume = Volume {
        boot: Boot {
            total_sectors,
            ..Boot::DEFAULT
        },
        cluster_size: 4096,
        record_size: 1024,
        mft: vec![(4, 2)],
        bitmap: vec![(7, 1)],
    };
    let mut image = vec![0xA5; START + partition_len + 5000];
    image[START..][..partition_len].fill(0);
    write(&mut image, volume.metadata());
    MemorySource::new(image)
}

fn write(image: &mut [u8], pieces: Vec<(u64, Vec<u8>)>) {
    for (offset, bytes) in pieces {
        image[START + offset as usize..][..bytes.len()].copy_from_slice(&bytes);
    }
}

fn partition(len: usize) -> Range<u64> {
    START as u64..(START + len) as u64
}

#[test]
fn space_after_last_cluster_is_used() {
    const MIB: usize = 1 << 20;
    // Whole clusters, sectors of the volume after them, bytes of the partition after the volume.
    for row in [
        (100, 0, 512),
        (100, 0, MIB),
        (104, 0, 512),
        (104, 0, MIB),
        (100, 7, 512),
        (103, 7, MIB),
    ] {
        let (clusters, sectors, after) = row;
        let len = clusters * 4096 + sectors * 512 + after;
        let source = empty_volume((clusters * 8 + sectors) as u64, len);

        let used = used_clusters(&source, partition(len))
            .within(&source, 0..len as u64)
            .unwrap();
        let units = len.div_ceil(4096);
        assert_eq!(used.len(), units.div_ceil(8), "{row:?}");
        for unit in 0..used.len() * 8 {
            // Bits after the end of the partition are not set.
            let expected = (clusters..units).contains(&unit);
            assert_eq!(bit(&used, unit), expected, "{row:?}: cluster {unit}");
        }
    }
}

/// Fails every read that touches a range.
struct Damaged {
    content: MemorySource,
    range: Range<u64>,
}

impl BlockSource for Damaged {
    fn size(&self) -> u64 {
        self.content.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset < self.range.end && self.range.start < offset + buf.len() as u64 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.content.read_at(offset, buf)
    }
}

#[test]
fn read_error_is_not_a_fallback() {
    const LEN: usize = 100 * 4096 + 512;
    let start = START as u64;
    let query = |failing_at: u64| {
        let source = Damaged {
            content: empty_volume(800, LEN),
            range: start + failing_at..start + failing_at + 1,
        };
        match Allocation::read(&source, partition(LEN))? {
            Allocation::Used(used) => used.within(&source, 0..LEN as u64),
            Allocation::AllUsed { reason } => panic!("all used: {reason}"),
        }
    };

    // An intact place, so that the failures below come from the damage.
    assert!(query(50 * 4096).is_ok());
    for (what, failing_at, offset) in [
        ("boot sector", 100, 0),
        ("record of $MFT", 4 * 4096 + 1023, 4 * 4096),
        (
            "record of $Bitmap",
            4 * 4096 + 6 * 1024,
            4 * 4096 + 6 * 1024,
        ),
        ("content of $Bitmap", 7 * 4096 + 12, 7 * 4096),
    ] {
        let result = query(failing_at);
        assert!(
            matches!(&result, Err(Error::Source { offset: found, source })
                if *found == start + offset && source.kind() == io::ErrorKind::TimedOut),
            "{what}: {result:?}"
        );
    }
}

/// 512-byte clusters, so that record 6 of `$MFT` (clusters 12 and 13 of the file) and every
/// 4096 bits of `$Bitmap` can be in different places, also before the previous run.
#[test]
fn fragmented_system_files_are_read_through_their_runs() {
    const CLUSTERS: usize = 5 * 4096;
    const LEN: usize = (CLUSTERS + 1) * 512;
    let volume = Volume {
        boot: Boot {
            sectors_per_cluster: 1,
            total_sectors: CLUSTERS as u64,
            mft_cluster: 900,
            ..Boot::DEFAULT
        },
        cluster_size: 512,
        record_size: 1024,
        mft: vec![(900, 5), (300, 8), (20_000, 1)],
        bitmap: vec![(15_000, 2), (200, 1), (201, 1), (CLUSTERS as u64 - 1, 1)],
    };
    let content: Vec<u8> = (0..CLUSTERS / 8).map(|at| (at * 7 % 251) as u8).collect();
    // Decoys, so that reading a neighbour of a run is noticed.
    let mut image = vec![0xA5; START + LEN];
    write(&mut image, volume.metadata());
    write(&mut image, volume.place(&volume.bitmap, &content));
    let source = MemorySource::new(image);

    let used = used_clusters(&source, partition(LEN));
    let mut expected = content;
    expected.push(1);
    let all = used.within(&source, 0..LEN as u64).unwrap();
    assert_eq!(all, expected);

    // Windows of 8 clusters x 1, 7 and 600, which start, end and lie across runs.
    for bytes in [1, 7, 600] {
        let window = bytes * 8 * 512;
        let pieces: Vec<u8> = (0..LEN as u64)
            .step_by(window)
            .flat_map(|start| {
                let end = (start + window as u64).min(LEN as u64);
                used.within(&source, start..end).unwrap()
            })
            .collect();
        assert_eq!(pieces, expected, "{bytes} bytes of the bitmap");
    }
}

#[test]
fn window_starts_at_a_byte_of_the_bitmap_and_ends_in_the_partition() {
    const LEN: usize = 100 * 4096 + 512;
    let len = LEN as u64;
    let source = empty_volume(800, LEN);
    let used = used_clusters(&source, partition(LEN));

    for (start, end, expected) in [
        (0, 0, vec![]),
        (32_768, 32_768, vec![]),
        (32_768, 32_769, vec![0]),
        // Clusters 96 to 100, of which the last is behind the volume.
        (96 * 4096, len, vec![0b1_0000]),
    ] {
        let result = used.within(&source, start..end).unwrap();
        assert_eq!(result, expected, "{start}..{end}");
    }
    for (start, end) in [
        (1, 8192),
        (4096, 8192),
        (len, len),
        (0, len + 1),
        (0, u64::MAX),
        (65_536, 32_768),
    ] {
        let result = used.within(&source, start..end);
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{start}..{end}: {result:?}"
        );
    }
}

/// Damage that the parser itself runs into. The rules of BR-02 have their own tests.
#[test]
fn unreadable_structures_mean_all_used() {
    const LEN: usize = 100 * 4096 + 512;
    const MFT: usize = 4 * 4096;
    const BITMAP: usize = MFT + 6 * 1024;
    // In both records the data attribute is at 128 and its runs are at 192.
    let rows: [(usize, &[u8], &str); 16] = [
        (3, b"MSDOS5.0", "no valid NTFS boot sector"),
        (40, &801_u64.to_le_bytes(), ""),
        (40, &802_u64.to_le_bytes(), "larger than its partition"),
        // A size in bytes that overflows to 0.
        (
            40,
            &(1_u64 << 55).to_le_bytes(),
            "larger than its partition",
        ),
        (48, &[100], "$MFT starts outside"),
        (48, &[0xFF; 8], "$MFT starts outside"),
        (MFT, b"BAAD", "no signature"),
        (MFT + 1022, &[0], "not written completely"),
        // One cluster holds 4 of the 7 records that are needed.
        (MFT + 192, &[0x11, 1], "ends before $Bitmap"),
        (BITMAP, b"BAAD", "no signature"),
        (BITMAP + 132, &[0; 4], "attributes of a file record"),
        (BITMAP + 128, &[0x90], "no unnamed data"),
        (BITMAP + 136, &[0], "inside its file record"),
        (BITMAP + 144, &[1], "does not start at the first"),
        (BITMAP + 194, &[100], "run list"),
        (BITMAP + 192, &[0], "does not cover"),
    ];
    for (at, bytes, expected) in rows {
        let mut image = vec![0; START + LEN];
        empty_volume(800, LEN).read_at(0, &mut image).unwrap();
        image[START + at..][..bytes.len()].copy_from_slice(bytes);

        match Allocation::read(&MemorySource::new(image), partition(LEN)).unwrap() {
            Allocation::AllUsed { reason } => {
                assert!(
                    !expected.is_empty() && reason.contains(expected),
                    "{at}: {reason}"
                );
            }
            Allocation::Used(_) => assert_eq!(expected, "", "{at}"),
        }
    }
}

#[test]
fn partition_shorter_than_a_boot_sector_is_all_used() {
    let source = empty_volume(800, 100 * 4096 + 512);
    let short = Allocation::read(&source, partition(511)).unwrap();
    assert!(matches!(short, Allocation::AllUsed { .. }), "{short:?}");
}
