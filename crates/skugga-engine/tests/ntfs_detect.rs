//! Recognising the file system of a partition (disk-layout FR-07, FR-13).

#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;

use skugga_engine::source::Provenance;
use std::io;
use std::ops::Range;
use std::path::Path;

use ntfs_builder::Boot;
use skugga_engine::Error;
use skugga_engine::probe::{Allocation, FileSystem, NtfsBoot};
use skugga_engine::source::{BlockSource, MemorySource};
use skugga_format::gpt::SectorSize;

/// Where the partition lies in the image.
const PARTITION: Range<u64> = 1024..4096;

/// A partition that starts with `content`. The bytes around it are not zero.
fn image(content: &[u8]) -> MemorySource {
    let mut image = vec![0xA5; 5000];
    image[1024..4096].fill(0);
    image[1024..1024 + content.len()].copy_from_slice(content);
    MemorySource::new(image)
}

fn probe(content: &[u8]) -> FileSystem {
    FileSystem::probe(&image(content), PARTITION).unwrap()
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

fn fallback_reason(source: &MemorySource, sector_size: SectorSize) -> &'static str {
    match Allocation::read(source, PARTITION, sector_size).unwrap() {
        Allocation::AllUsed { reason } => reason,
        Allocation::Used(used) => panic!("{used:?}"),
    }
}

/// Not usable as NTFS, and the allocation says which size is the reason (FR-10).
#[test]
fn ntfs_boot_sector_with_impossible_sizes_is_invalid() {
    const SECTOR: &str = "sector size";
    const CLUSTER: &str = "cluster size";
    const RECORD: &str = "file record size";
    // Bytes per sector, sectors per cluster, clusters per record, what is out of range.
    let rows = [
        (0, 8, -10, SECTOR),
        (256, 8, -10, SECTOR),
        (1024, 8, -10, SECTOR),
        (u16::MAX, 8, -10, SECTOR),
        (512, 0, -10, CLUSTER),
        (512, 3, -10, CLUSTER),
        // 4 MiB clusters, and powers of two that no integer holds.
        (512, 0xF3, -10, CLUSTER),
        (4096, 0xF6, -12, CLUSTER),
        (512, 0xC0, -10, CLUSTER),
        (512, 0x81, -10, CLUSTER),
        (512, 8, 0, RECORD),
        (512, 1, 3, RECORD),
        // Records below the 512 bytes that one check value covers, and above 4 KiB.
        (512, 8, -8, RECORD),
        (4096, 1, -8, RECORD),
        (512, 8, 2, RECORD),
        (512, 8, -13, RECORD),
        (512, 0xF4, i8::MAX, RECORD),
        (512, 8, -64, RECORD),
        (512, 8, i8::MIN, RECORD),
    ];
    for row in rows {
        let (bytes_per_sector, sectors_per_cluster, clusters_per_record, expected) = row;
        let boot = Boot {
            bytes_per_sector,
            sectors_per_cluster,
            clusters_per_record,
            ..Boot::DEFAULT
        };
        let source = image(&boot.build());
        let file_system = FileSystem::probe(&source, PARTITION).unwrap();
        assert_eq!(file_system, FileSystem::InvalidNtfs, "{row:?}");

        let sector_size = SectorSize::new(bytes_per_sector.into()).unwrap_or(SectorSize::B512);
        let reason = fallback_reason(&source, sector_size);
        assert!(reason.contains(expected), "{row:?}: {reason}");
    }
}

/// Windows makes records of 1 KiB on a disk with sectors of 4 KiB.
#[test]
fn ntfs_boot_sector_with_records_below_the_sector_size_is_valid() {
    let boot = Boot {
        bytes_per_sector: 4096,
        sectors_per_cluster: 1,
        clusters_per_record: -10,
        ..Boot::DEFAULT
    };
    let source = image(&boot.build());
    let file_system = FileSystem::probe(&source, PARTITION).unwrap();
    assert!(
        matches!(file_system, FileSystem::Ntfs(boot) if boot.record_size == 1024),
        "{file_system:?}"
    );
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

#[test]
fn failed_read_is_reported_with_its_offset_in_the_image() {
    let result = FileSystem::probe(&Failing, PARTITION);
    assert!(
        matches!(&result, Err(Error::Source { offset: 1024, source })
            if source.kind() == io::ErrorKind::TimedOut),
        "{result:?}"
    );
}
