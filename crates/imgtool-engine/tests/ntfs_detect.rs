//! Recognising the file system of a partition (disk-layout FR-07, FR-13).

#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;

use std::io;
use std::ops::Range;

use imgtool_engine::Error;
use imgtool_engine::probe::{FileSystem, NtfsBoot};
use imgtool_engine::source::{BlockSource, MemorySource};
use ntfs_builder::Boot;

/// Where the partition lies in the image.
const PARTITION: Range<u64> = 1024..4096;

/// Examines a partition that starts with `content`. The bytes around it are not zero.
fn probe(content: &[u8]) -> FileSystem {
    let mut image = vec![0xA5; 5000];
    image[1024..4096].fill(0);
    image[1024..1024 + content.len()].copy_from_slice(content);
    FileSystem::probe(&MemorySource::new(image), PARTITION).unwrap()
}

#[test]
fn bitlocker_volume_is_recognised() {
    // BitLocker keeps the other fields of the NTFS boot sector.
    let mut sector = Boot::DEFAULT.build();
    sector[3..11].copy_from_slice(b"-FVE-FS-");

    assert_eq!(probe(&sector), FileSystem::BitLocker);
}

#[test]
fn ntfs_boot_sector_gives_sizes_and_serial_number() {
    const KIB: u32 = 1024;
    // Bytes per sector, sectors per cluster, clusters per record, cluster size, record size.
    let rows = [
        (512, 1, 2, 512, KIB),
        (512, 1, -10, 512, KIB),
        (512, 1, 1, 512, 512),
        (512, 8, -10, 4 * KIB, KIB),
        (512, 8, 1, 4 * KIB, 4 * KIB),
        (512, 128, -10, 64 * KIB, KIB),
        // Sector counts above 128 are stored as a negative power of two.
        (512, 0xF8, -10, 128 * KIB, KIB),
        (512, 0xF4, -12, 2048 * KIB, 4 * KIB),
        (4096, 1, -12, 4 * KIB, 4 * KIB),
        (4096, 1, 1, 4 * KIB, 4 * KIB),
        (4096, 0xF7, -12, 2048 * KIB, 4 * KIB),
    ];
    for row in rows {
        let (bytes_per_sector, sectors_per_cluster, clusters_per_record, cluster_size, record_size) =
            row;
        let boot = Boot {
            bytes_per_sector,
            sectors_per_cluster,
            clusters_per_record,
            ..Boot::DEFAULT
        };

        let expected = NtfsBoot {
            cluster_size,
            record_size,
            serial_number: 0xF2E1_D2C3_B4A5_9682,
        };
        assert_eq!(probe(&boot.build()), FileSystem::Ntfs(expected), "{row:?}");
    }
}

#[test]
fn ntfs_boot_sector_with_impossible_sizes_is_unknown() {
    // Bytes per sector, sectors per cluster, clusters per record.
    let rows = [
        (0, 8, -10),
        (256, 8, -10),
        (1024, 8, -10),
        (u16::MAX, 8, -10),
        (512, 0, -10),
        (512, 3, -10),
        // 4 MiB clusters, and powers of two that no integer holds.
        (512, 0xF3, -10),
        (4096, 0xF6, -12),
        (512, 0xC0, -10),
        (512, 0x81, -10),
        (512, 8, 0),
        (512, 1, 3),
        // Records below a sector and above 4 KiB.
        (512, 8, -8),
        (4096, 1, -10),
        (512, 8, 2),
        (512, 8, -13),
        (512, 0xF4, i8::MAX),
        (512, 8, -64),
        (512, 8, i8::MIN),
    ];
    for row in rows {
        let (bytes_per_sector, sectors_per_cluster, clusters_per_record) = row;
        let boot = Boot {
            bytes_per_sector,
            sectors_per_cluster,
            clusters_per_record,
            ..Boot::DEFAULT
        };
        assert_eq!(probe(&boot.build()), FileSystem::Unknown, "{row:?}");
    }
}

#[test]
fn other_content_is_unknown() {
    let mut fat = Boot::DEFAULT.build();
    fat[3..11].copy_from_slice(b"MSDOS5.0");
    let mut almost_ntfs = Boot::DEFAULT.build();
    almost_ntfs[10] = 0;
    let mut shifted = vec![0];
    shifted.extend(Boot::DEFAULT.build());

    let rows: [(&str, &[u8]); 5] = [
        ("zeros", &[]),
        ("ones", &[0xFF; 512]),
        ("FAT", &fat),
        ("incomplete id", &almost_ntfs),
        ("id at another offset", &shifted),
    ];
    for (name, content) in rows {
        assert_eq!(probe(content), FileSystem::Unknown, "{name}");
    }
}

#[test]
fn partition_shorter_than_a_boot_sector_is_unknown() {
    let source = MemorySource::new(Boot::DEFAULT.build().to_vec());
    let probe = |partition| FileSystem::probe(&source, partition).unwrap();

    assert!(matches!(probe(0..512), FileSystem::Ntfs(_)));
    for len in [0, 1, 11, 511] {
        assert_eq!(probe(0..len), FileSystem::Unknown, "{len} bytes");
    }
}

struct Failing;

impl BlockSource for Failing {
    fn size(&self) -> u64 {
        1 << 20
    }

    fn read_at(&self, _offset: u64, _buf: &mut [u8]) -> io::Result<()> {
        Err(io::ErrorKind::TimedOut.into())
    }
}

#[test]
fn failed_read_is_reported_with_its_offset_in_the_image() {
    let result = FileSystem::probe(&Failing, PARTITION);
    assert!(
        matches!(&result, Err(Error::Source { offset: 1024, source })
            if source.kind() == io::ErrorKind::TimedOut),
        "{result:?}"
    );
}
