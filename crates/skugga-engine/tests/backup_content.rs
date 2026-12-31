//! Which parts of a partition are stored (image-backup FR-01, FR-04, FR-05, BR-01).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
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
mod ntfs_partition;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "support/sparse_partition.rs"]
mod sparse_partition;
#[path = "support/stored_units.rs"]
mod stored_units;

use std::fs;
use std::path::Path;

use backup_content::StoredStream;
use backup_run::{FailingAt, Recording, Replaced, back_up, new_repository, run};
use images::{Image, SECTOR, noise};
use ntfs_image::bit;
use ntfs_partition::{NtfsPartition, stamped};
use skugga_engine::Error;
use skugga_engine::report::Warning;
use skugga_engine::source::MemorySource;
use skugga_format::manifest::{Consistency, Encryption, FileSystem, StreamContent};
use skugga_repo::session::SessionOptions;
use sparse_partition::Sparse;
use stored_units::Expected;

const CHUNK: usize = 64 << 10;
/// With chunks of 64 KiB, a region map covers 64 MiB.
const REGION: usize = 1024 * CHUNK;

// In the byte order of a partition table.
const EFI: [u8; 16] = *b"\x28\x73\x2A\xC1\x1F\xF8\xD2\x11\xBA\x4B\x00\xA0\xC9\x3E\xC9\x3B";
const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";

/// A partition with 4 KiB clusters.
const SMALL: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 1000,
    tail: 3 * SECTOR,
    flags: 0,
};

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

/// The volume of a fixture, its cluster size, and which clusters the ntfs tools call used. The
/// others are filled with bytes that must not be stored.
fn fixture_volume(name: &str) -> (Vec<u8>, usize, Vec<bool>) {
    let mut volume = zstd::decode_all(&fixture(&format!("{name}.img.zst"))[..]).unwrap();
    let reference = fixture(&format!("{name}.bitmap"));
    let unit: usize = recorded(name, "cluster_size").parse().unwrap();
    let clusters: usize = recorded(name, "cluster_count").parse().unwrap();
    // The backup boot sector follows the last cluster.
    let used: Vec<_> = (0..volume.len().div_ceil(unit))
        .map(|cluster| cluster >= clusters || bit(&reference, cluster))
        .collect();
    for (cluster, _) in volume
        .chunks_mut(unit)
        .zip(&used)
        .filter(|(_, used)| !**used)
    {
        cluster.fill(0xDB);
    }
    (volume, unit, used)
}

/// Content, file system, encryption, allocation unit and consistency.
type Codes = (StreamContent, FileSystem, Encryption, usize, Consistency);

fn codes(stored: &StoredStream) -> Codes {
    let stream = &stored.stream;
    (
        stream.content,
        stream.file_system,
        stream.encryption,
        stream.allocation_unit.bytes() as usize,
        stream.consistency,
    )
}

const UNKNOWN: Codes = (
    StreamContent::AllSectors,
    FileSystem::Unknown,
    Encryption::Unknown,
    4096,
    Consistency::UnchangedFile,
);
const NOT_STORED: Codes = (
    StreamContent::NotStored,
    FileSystem::Unknown,
    Encryption::None,
    4096,
    Consistency::NotApplicable,
);
const FALLBACK: Codes = (
    StreamContent::AllSectors,
    FileSystem::Ntfs,
    Encryption::None,
    4096,
    Consistency::UnchangedFile,
);

const fn trusted_ntfs(cluster_size: usize) -> Codes {
    (
        StreamContent::UsedUnits,
        FileSystem::Ntfs,
        Encryption::None,
        cluster_size,
        Consistency::UnchangedFile,
    )
}

#[test]
fn backup_holds_all_used_units() {
    for name in [
        "f1-clusters-512",
        "f2-clusters-4k",
        "f3-clusters-64k",
        "f4-fragmented",
        "f5-full",
        "f6-compressed",
    ] {
        let (volume, unit, used) = fixture_volume(name);
        let efi = noise(1, 2 * CHUNK + 5 * SECTOR);
        let expected_efi = Expected::all(&efi, CHUNK);
        let expected = Expected::new(&volume, unit, &used, CHUNK);
        let parts = [
            (EFI, efi),
            (RESERVED, noise(2, CHUNK)),
            (BASIC_DATA, volume),
        ];
        let source = MemorySource::new(Image::with_types(SECTOR, &parts).bytes);

        let (report, streams) = back_up(&source, CHUNK);

        let found: Vec<_> = streams.iter().map(codes).collect();
        assert_eq!(found, [UNKNOWN, NOT_STORED, trusted_ntfs(unit)], "{name}");
        expected_efi.check(&streams[0], name);
        assert!(streams[1].stream.map_ids.is_empty(), "{name}");
        expected.check(&streams[2], name);
        let serial_number = u64::from_str_radix(&recorded(name, "serial_number"), 16).unwrap();
        let found = streams.iter().map(|stored| stored.stream.volume_serial);
        assert!(found.eq([0, 0, serial_number]), "{name}");
        assert_eq!(
            report.used_bytes,
            expected_efi.used_bytes + expected.used_bytes,
            "{name}"
        );
        assert_eq!(report.warnings, [], "{name}");
    }
}

#[test]
fn fallback_stores_all_sectors_with_warning() {
    // Only the system clusters are marked as used, which must not matter.
    let build = |partition: NtfsPartition| (BASIC_DATA, partition.build(Vec::new(), &[]).bytes);
    let dirty = NtfsPartition { flags: 1, ..SMALL };
    // The unit of the backup does not follow the cluster size.
    let large_clusters = NtfsPartition {
        cluster_size: 64 << 10,
        clusters: 20,
        ..dirty
    };
    let parts = [
        (EFI, noise(1, CHUNK)),
        build(SMALL),
        build(dirty),
        build(large_clusters),
    ];
    let source = MemorySource::new(Image::with_types(SECTOR, &parts).bytes);

    let (report, streams) = back_up(&source, CHUNK);

    let found: Vec<_> = streams.iter().map(codes).collect();
    assert_eq!(found, [UNKNOWN, trusted_ntfs(4096), FALLBACK, FALLBACK]);
    for number in [3, 4] {
        let (_, content) = &parts[number - 1];
        let stored = &streams[number - 1];
        Expected::all(content, CHUNK).check(stored, &format!("partition {number}"));
        assert_eq!(
            stored.stream.volume_serial,
            ntfs_builder::Boot::DEFAULT.serial_number
        );
    }
    let warning = |partition| Warning::AllSectorsStored {
        partition,
        reason: "the volume was not closed cleanly: it is marked as dirty",
    };
    assert_eq!(report.warnings, [warning(3), warning(4)]);
}

/// Chunk size, cluster size, size of the partition, bytes of it after the last cluster.
const SPARSE: [(usize, usize, usize, usize); 6] = [
    (CHUNK, 512, REGION + 9 * CHUNK, SECTOR),
    (CHUNK, 4096, REGION + 8 * CHUNK + 3 * SECTOR, 3 * SECTOR),
    (
        CHUNK,
        4096,
        2 * REGION + 9 * CHUNK + 5 * SECTOR,
        CHUNK + 5 * SECTOR,
    ),
    (CHUNK, CHUNK, REGION + 8 * CHUNK + 7 * SECTOR, 7 * SECTOR),
    // Clusters larger than a chunk.
    (
        CHUNK,
        2 << 20,
        REGION + (16 << 20) + CHUNK + SECTOR,
        CHUNK + SECTOR,
    ),
    // Exactly three regions of larger chunks.
    (2 * CHUNK, 4096, 3 * 2 * REGION, 4096),
];

#[test]
fn single_used_clusters_are_found_and_the_rest_is_not_read() {
    for row in SPARSE {
        let case = format!("{row:?}");
        let (chunk_size, cluster_size, len, tail) = row;
        let sparse = Sparse::new(chunk_size, cluster_size, len, tail);
        let content = sparse.build();
        let expected = Expected::new(&content.bytes, cluster_size, &content.used, chunk_size);
        for (at, kind) in sparse.kinds() {
            assert_eq!(expected.kinds[at / chunk_size], kind, "{case}: {at}");
        }

        let image = Image::with_types(SECTOR, &[(BASIC_DATA, content.bytes)]);
        let start = image.partitions[0].start;
        let source = Recording::new(image.bytes);
        let (report, streams) = back_up(&source, chunk_size);

        assert_eq!(codes(&streams[0]), trusted_ntfs(cluster_size), "{case}");
        let regions = len.div_ceil(1024 * chunk_size);
        assert_eq!(streams[0].stream.map_ids.len(), regions, "{case}");
        expected.check(&streams[0], &case);
        assert_eq!(report.used_bytes, expected.used_bytes, "{case}");
        let unused: Vec<_> = expected.unused_chunks(chunk_size).collect();
        for read in source.reads.lock().unwrap().iter() {
            let found = unused
                .iter()
                .find(|chunk| read.start < start + chunk.end && start + chunk.start < read.end);
            assert_eq!(found, None, "{case}: {read:?}");
        }
    }
}

/// `$Bitmap` is in one piece here, so a query for more than a region would be a longer read.
#[test]
fn bitmap_is_read_for_one_region_at_a_time() {
    let sparse = Sparse::new(CHUNK, 4096, 2 * REGION + CHUNK + SECTOR, SECTOR);
    let content = sparse.build();
    let image = Image::with_types(SECTOR, &[(BASIC_DATA, content.bytes)]);
    let bitmap = image.partitions[0].start + sparse.partition.bitmap().start * 4096;
    let source = Recording::new(image.bytes);

    back_up(&source, CHUNK);

    let region = REGION / 4096 / 8;
    let len = sparse.partition.clusters.div_ceil(8);
    let reads = source.reads.lock().unwrap();
    let queries: Vec<_> = reads
        .iter()
        .filter(|read| read.start >= bitmap && read.end <= bitmap + len && read.len() > 1)
        .map(|read| read.start - bitmap..read.end - bitmap)
        .collect();
    assert_eq!(queries, [0..region, region..2 * region, 2 * region..len]);
}

/// The part of `$Bitmap` for the second region is only read during the run.
#[test]
fn unreadable_bitmap_gives_no_backup() {
    let sparse = Sparse::new(CHUNK, 4096, REGION + CHUNK + SECTOR, SECTOR);
    let content = sparse.build();
    let image = Image::with_types(SECTOR, &[(BASIC_DATA, content.bytes)]);
    let bitmap = image.partitions[0].start + sparse.partition.bitmap().start * 4096;
    let second = (bitmap + REGION / 4096 / 8) as u64;
    let source = FailingAt(second, MemorySource::new(image.bytes));
    let (_directory, repository) = new_repository(CHUNK);

    let result = run(&source, &repository);

    assert!(
        matches!(&result, Err(Error::Source { offset, .. }) if *offset == second),
        "{result:?}"
    );
    let list = repository.backups().unwrap();
    assert!(list.valid.is_empty() && list.damaged.is_empty());
}

/// Another session holds the writer lock, so a call that tried to take it would get `Locked`.
#[test]
fn all_partitions_are_examined_before_the_session_starts() {
    let parts = [
        (EFI, stamped(CHUNK)),
        (BASIC_DATA, SMALL.build(Vec::new(), &[]).bytes),
    ];
    let image = Image::with_types(SECTOR, &parts);
    let last = image.partitions[1].start as u64;
    let source = FailingAt(last, MemorySource::new(image.bytes));
    let (_directory, repository) = new_repository(CHUNK);
    let _session = repository
        .start_session(&SessionOptions::default())
        .unwrap();

    let result = run(&source, &repository);

    assert!(
        matches!(&result, Err(Error::Source { offset, .. }) if *offset == last),
        "{result:?}"
    );
}

/// The volumes have different cluster sizes, so that mixing them up cannot go unnoticed.
#[test]
fn image_replaced_at_any_read_gives_no_backup() {
    let image = |cluster_size: usize| {
        let partition = NtfsPartition {
            cluster_size,
            clusters: (4 << 20) / cluster_size,
            ..SMALL
        };
        let content = partition.build(Vec::new(), &[]).bytes;
        Image::with_types(SECTOR, &[(BASIC_DATA, content)]).bytes
    };
    let images = [4096, 64 << 10].map(image);
    for [before, after] in [[0, 1], [1, 0]] {
        let source = Recording::new(images[before].clone());
        back_up(&source, CHUNK);
        let reads = source.reads.lock().unwrap().len();
        for replaced_at in 0..reads {
            let source = Replaced::new([before, after].map(|it| images[it].clone()), replaced_at);
            let (_directory, repository) = new_repository(CHUNK);

            let result = run(&source, &repository);

            assert!(
                matches!(result, Err(Error::Source { .. })),
                "image {before}, read {replaced_at}: {result:?}"
            );
            let list = repository.backups().unwrap();
            assert!(list.valid.is_empty() && list.damaged.is_empty());
        }
    }
}
