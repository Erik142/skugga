//! NTFS metadata that cannot be trusted means "all used" (disk-layout FR-10, BR-02).

#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
mod ntfs_image;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;

use std::io;

use imgtool_engine::Error;
use imgtool_engine::probe::Allocation;
use imgtool_engine::source::{BlockSource, MemorySource};
use imgtool_format::gpt::SectorSize;
use ntfs_builder::Boot;
use ntfs_image::{Damaged, START, bit, marked, partition, small_image, write_volume};
use ntfs_volume::Volume;

/// 100 clusters and the backup boot sector.
const LEN: usize = 100 * 4096 + 512;
/// Records of `small_image`. In each, the first attribute is at 56 and the data attribute at 128.
const MFT: usize = 4 * 4096;
const BITMAP: usize = MFT + 6 * 1024;
const CONTENT: usize = 7 * 4096;

/// Offsets of the data attribute's fields in a record.
const FLAGS: usize = 128 + 12;
const HIGHEST_CLUSTER: usize = 128 + 24;
const DATA_LEN: usize = 128 + 48;
const VALID_LEN: usize = 128 + 56;
const RUNS: usize = 128 + 64;

/// What is written where in the partition, and a part of the reason. Without a reason, the
/// clusters of `$Bitmap` are expected.
type Row = (usize, &'static [u8], &'static str);

const ROWS: [Row; 45] = [
    // The unchanged volume.
    (0, &[0xEB], ""),
    // The boot sector.
    (11, &[0, 4], "sector size"),
    (13, &[0], "cluster size"),
    (13, &[3], "cluster size"),
    (13, &[0xF3], "cluster size"),
    (64, &[0xF8], "file record size"),
    (40, &[0x21, 3], ""),
    (40, &[0x22, 3], "larger than its partition"),
    // `$MFT`, and a run list that leads elsewhere than the boot sector.
    (MFT, b"BAAD", "no signature"),
    (MFT + 22, &[0], "not in use"),
    (MFT + 1022, &[0], "not written completely"),
    (MFT + FLAGS, &[1], "compressed, sparse or encrypted"),
    (MFT + VALID_LEN, &[0, 27], "ends before $Bitmap"),
    (MFT + VALID_LEN, &[0, 28], ""),
    (MFT + RUNS + 2, &[3], "$MFT does not start where"),
    // The rest of a very fragmented `$MFT` is in such a list, but it is not needed.
    (MFT + 56, &[0x20], ""),
    // The record of `$Bitmap`.
    (BITMAP, b"BAAD", "no signature"),
    (BITMAP + 22, &[0], "not in use"),
    (BITMAP + 22, &[2], "not in use"),
    (BITMAP + 510, &[0], "not written completely"),
    (BITMAP + 1023, &[0], "not written completely"),
    (BITMAP + 6, &[2], "not written completely"),
    (BITMAP + 56, &[0x20], "attribute list"),
    (BITMAP + 136, &[0], "inside its file record"),
    (BITMAP + FLAGS, &[1, 0], "compressed, sparse or encrypted"),
    (
        BITMAP + FLAGS,
        &[0, 0x80],
        "compressed, sparse or encrypted",
    ),
    (
        BITMAP + FLAGS,
        &[0, 0x40],
        "compressed, sparse or encrypted",
    ),
    // Sparse, before the volume, and its last and the next cluster.
    (BITMAP + RUNS, &[1, 1, 0], "run list"),
    (BITMAP + RUNS + 2, &[0xFF], "run list"),
    (BITMAP + RUNS + 2, &[99], "boot sector as unused"),
    (BITMAP + RUNS + 2, &[100], "run list"),
    (BITMAP + RUNS, &[0], "does not cover"),
    (
        BITMAP + HIGHEST_CLUSTER,
        &[1],
        "does not end where its attribute",
    ),
    // 100 clusters need 13 bytes.
    (BITMAP + VALID_LEN, &[13, 0], ""),
    (BITMAP + VALID_LEN, &[12, 0], "does not cover"),
    (BITMAP + VALID_LEN, &[0; 8], "does not cover"),
    (BITMAP + VALID_LEN, &[0xFF; 8], "sizes"),
    (BITMAP + VALID_LEN, &[1, 16], "sizes"),
    (BITMAP + DATA_LEN, &[12, 0], "sizes"),
    (
        BITMAP + DATA_LEN,
        &[12, 0, 0, 0, 0, 0, 0, 0, 12, 0],
        "does not cover",
    ),
    (BITMAP + DATA_LEN, &[1, 16], "sizes"),
    // The self-check. The first byte describes clusters 0 to 7.
    (CONTENT, &[0b1001_0000], "marks the boot sector as unused"),
    (CONTENT, &[0b1000_0001], "marks $MFT as unused"),
    (CONTENT, &[0b0001_0001], "marks itself as unused"),
    (CONTENT, &[0b1001_0001], ""),
];

fn changed_image(at: usize, bytes: &[u8]) -> MemorySource {
    let mut image = small_image(800, LEN);
    image[START + at..][..bytes.len()].copy_from_slice(bytes);
    MemorySource::new(image)
}

fn read(source: &dyn BlockSource, sector_size: SectorSize) -> Result<Allocation, Error> {
    Allocation::read(source, partition(LEN), sector_size)
}

/// The clusters that the unchanged `$Bitmap` marks, and the one after the volume.
fn assert_recorded_clusters(source: &dyn BlockSource, allocation: &Allocation, what: &str) {
    let Allocation::Used(used) = allocation else {
        panic!("{what}: {allocation:?}");
    };
    let used = used.within(source, 0..LEN as u64).unwrap();
    let found: Vec<_> = (0..used.len() * 8).filter(|&at| bit(&used, at)).collect();
    assert_eq!(found, [0, 4, 7, 100], "{what}");
}

fn assert_all_used(allocation: &Allocation, expected: &str, what: &str) {
    assert!(
        matches!(allocation, Allocation::AllUsed { reason } if reason.contains(expected)),
        "{what}: {allocation:?} without {expected:?}"
    );
}

#[test]
fn doubtful_ntfs_metadata_means_all_used() {
    for (at, bytes, expected) in ROWS {
        let what = format!("{bytes:02X?} at {at}");
        let source = changed_image(at, bytes);
        let allocation = read(&source, SectorSize::B512).unwrap();
        if expected.is_empty() {
            assert_recorded_clusters(&source, &allocation, &what);
        } else {
            assert_all_used(&allocation, expected, &what);
        }
    }
}

#[test]
fn read_error_in_doubtful_metadata_is_not_a_fallback() {
    for (at, bytes, _) in ROWS {
        let failing = (START + at) as u64;
        let source = Damaged {
            content: changed_image(at, bytes),
            range: failing..failing + 1,
        };
        let result = read(&source, SectorSize::B512);
        assert!(
            matches!(&result, Err(Error::Source { offset, source })
                if *offset <= failing && source.kind() == io::ErrorKind::TimedOut),
            "{bytes:02X?} at {at}: {result:?}"
        );
    }
}

/// The same volume with sectors of 4096 bytes. Fixups still protect units of 512 bytes.
#[test]
fn sector_size_of_volume_and_disk_must_agree() {
    let large = Boot {
        bytes_per_sector: 4096,
        sectors_per_cluster: 1,
        total_sectors: 100,
        ..Boot::DEFAULT
    };
    // A record cannot be smaller than a sector.
    let mut volume = Volume {
        boot: Boot {
            clusters_per_record: 1,
            ..large
        },
        cluster_size: 4096,
        record_size: 4096,
        mft: vec![(10, 7)],
        bitmap: vec![(7, 1)],
        log: vec![(20, 50)],
        flags: 0,
    };
    volume.boot.mft_cluster = 10;
    let mut image = vec![0; START + LEN];
    write_volume(&mut image, &volume, &marked(&volume, vec![0; 4096]));
    let large = MemorySource::new(image);
    let small = MemorySource::new(small_image(800, LEN));

    let allocation = read(&large, SectorSize::B4096).unwrap();
    assert!(matches!(allocation, Allocation::Used(_)), "{allocation:?}");
    let allocation = read(&small, SectorSize::B512).unwrap();
    assert_recorded_clusters(&small, &allocation, "512 bytes");

    const EXPECTED: &str = "sector size of the disk";
    let allocation = read(&large, SectorSize::B512).unwrap();
    assert_all_used(&allocation, EXPECTED, "4096 on 512");
    let allocation = read(&small, SectorSize::B4096).unwrap();
    assert_all_used(&allocation, EXPECTED, "512 on 4096");
}

/// Each cluster counts, also the second one of a record and those of later runs.
#[test]
fn every_system_cluster_must_be_marked_as_used() {
    const CLUSTERS: usize = 5 * 4096;
    let len = (CLUSTERS + 1) * 512;
    let volume = Volume {
        boot: Boot {
            sectors_per_cluster: 1,
            total_sectors: CLUSTERS as u64,
            mft_cluster: 900,
            ..Boot::DEFAULT
        },
        cluster_size: 512,
        record_size: 1024,
        mft: vec![(900, 14)],
        // The last run is longer than the bitmap needs, and lies across bytes of it.
        bitmap: vec![(15_000, 2), (200, 1), (CLUSTERS as u64 - 1, 1), (301, 20)],
        log: vec![(5000, 400)],
        flags: 0,
    };
    let all_used = |unmarked: Option<u64>| {
        let mut content = marked(&volume, vec![0; CLUSTERS / 8]);
        if let Some(cluster) = unmarked {
            content[cluster as usize / 8] ^= 1 << (cluster % 8);
        }
        let mut image = vec![0; START + len];
        write_volume(&mut image, &volume, &content);
        let source = MemorySource::new(image);
        match Allocation::read(&source, partition(len), SectorSize::B512).unwrap() {
            Allocation::Used(_) => false,
            Allocation::AllUsed { reason } => {
                assert!(reason.contains("as unused"), "{reason}");
                true
            }
        }
    };

    assert!(!all_used(None));
    let clusters = volume.system_clusters();
    assert_eq!(clusters.len(), 1 + 2 + 24);
    for cluster in clusters {
        assert!(all_used(Some(cluster)), "cluster {cluster}");
    }
}
