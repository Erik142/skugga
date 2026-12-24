//! Nothing that a disk holds makes the engine panic (disk-layout FR-17, AC-17).

#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[allow(dead_code, reason = "shared with other tests")]
#[path = "support/ntfs_image.rs"]
mod ntfs_image;
#[allow(dead_code, reason = "shared with other tests")]
#[path = "support/ntfs_log.rs"]
mod ntfs_log;
#[allow(dead_code, reason = "shared with other tests")]
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;

use std::ops::Range;

use gpt_builder::{ENTRIES_CRC, Entry, GptImage, crc32, name, put, seal_header};
use imgtool_engine::layout::DiskLayout;
use imgtool_engine::probe::{Allocation, FileSystem};
use imgtool_engine::source::{BlockSource, MemorySource};
use imgtool_format::gpt::SectorSize;
use ntfs_image::{START, partition, small_image};
use ntfs_log::RestartPage;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};

const SECTORS: u64 = 64;
const PARTITION_LEN: usize = 100 * 4096;
/// The parts of `small_image` that are parsed, in its partition: the boot sector, `$MFT`,
/// `$Bitmap` and the restart pages.
const METADATA: [Range<usize>; 4] = [
    0..512,
    4 * 4096..4 * 4096 + 7 * 1024,
    7 * 4096..7 * 4096 + 512,
    10 * 4096..12 * 4096,
];
/// The entry array of a table with 4 entries.
const ARRAY_LEN: usize = 4 * 128;

/// Where to write, and what. Values at the limits find overflows that random bytes miss.
type Change = (Index, Vec<u8>);

fn changes() -> impl Strategy<Value = Vec<Change>> {
    let edge = select(vec![0, 1, 2, 127, 128, 0xFFFF, 1 << 31, 1 << 63, u64::MAX]);
    let value = prop_oneof![
        vec(any::<u8>(), 1..9),
        (edge, select(vec![1, 2, 4, 8]))
            .prop_map(|(value, len)| value.to_le_bytes()[..len].to_vec()),
    ];
    vec((any::<Index>(), value), 1..6)
}

/// Writes each change into one of `ranges` of `image`.
fn apply(image: &mut [u8], ranges: &[Range<usize>], changes: &[Change]) {
    let places: Vec<usize> = ranges.iter().cloned().flatten().collect();
    for (at, bytes) in changes {
        let start = places[at.index(places.len())];
        let len = bytes.len().min(image.len() - start);
        image[start..start + len].copy_from_slice(&bytes[..len]);
    }
}

fn gpt_image(sector_size: usize) -> Vec<u8> {
    let entry = |seed: u8, first_lba| {
        Some(Entry {
            type_guid: [seed; 16],
            guid: [seed; 16],
            first_lba,
            last_lba: first_lba + 1,
            attributes: 1,
            name: name("data"),
        })
    };
    let mut disk = GptImage::new(sector_size, SECTORS, vec![entry(1, 4), entry(2, 8)]);
    disk.entry_count = 4;
    disk.build()
}

/// Where header and entry array of both tables are: the primary ones, then the backup ones.
fn tables(sector_size: usize) -> [(Range<usize>, Range<usize>); 2] {
    let sector = |lba: u64| lba as usize * sector_size;
    let array = |lba| sector(lba)..sector(lba) + ARRAY_LEN;
    let header = |lba| sector(lba)..sector(lba + 1);
    let backup_array = SECTORS - 1 - ARRAY_LEN.div_ceil(sector_size) as u64;
    [
        (header(1), array(2)),
        (header(SECTORS - 1), array(backup_array)),
    ]
}

fn correct_checksums(image: &mut [u8], sector_size: usize) {
    for (header, array) in tables(sector_size) {
        let crc = crc32(&image[array]);
        put(&mut image[header.clone()], ENTRIES_CRC, &crc.to_le_bytes());
        seal_header(&mut image[header]);
    }
}

/// Runs everything that reads a partition.
fn read_partition(source: &dyn BlockSource, partition: Range<u64>, sector_size: SectorSize) {
    let _ = FileSystem::probe(source, partition.clone());
    let Ok(Allocation::Used(used)) = Allocation::read(source, partition.clone(), sector_size)
    else {
        return;
    };
    let len = partition.end - partition.start;
    let _ = used.within(source, 0..len.min(1 << 20));
}

fn read_disk(image: Vec<u8>) {
    let source = MemorySource::new(image);
    for hint in [None, Some(512), Some(4096)] {
        let Ok(layout) = DiskLayout::read(&source, hint) else {
            continue;
        };
        for entry in &layout.gpt.partitions {
            let start = entry.first_lba * u64::from(layout.gpt.sector_size.bytes());
            read_partition(&source, start..start + entry.len, layout.gpt.sector_size);
        }
    }
}

/// `small_image` with a clean log that has restart pages, so that they are parsed too.
fn ntfs() -> Vec<u8> {
    let mut image = small_image(800, PARTITION_LEN);
    let pages = [RestartPage::CLEAN.build(), RestartPage::CLEAN.build()].concat();
    put(&mut image, START + METADATA[3].start, &pages);
    image
}

/// Without this, the properties below could pass without ever getting past the first check.
#[test]
fn unchanged_images_of_the_properties_are_accepted() {
    for sector_size in [512, 4096] {
        let mut image = gpt_image(sector_size);
        let built = image.clone();
        correct_checksums(&mut image, sector_size);
        assert_eq!(image, built, "{sector_size}");
        DiskLayout::read(&MemorySource::new(image), None).unwrap();
    }
    let source = MemorySource::new(ntfs());
    let allocation = Allocation::read(&source, partition(PARTITION_LEN), SectorSize::B512);
    assert!(
        matches!(allocation, Ok(Allocation::Used(_))),
        "{allocation:?}"
    );
}

/// Bytes that now and then start like a structure that is looked for.
fn arbitrary_image() -> impl Strategy<Value = Vec<u8>> {
    let signature = select(vec![
        (0, &b""[..]),
        (3, b"NTFS    "),
        (3, b"-FVE-FS-"),
        (510, b"\x55\xAA"),
        (512, b"EFI PART"),
        (4096, b"EFI PART"),
    ]);
    (vec(any::<u8>(), 0..10_000), signature).prop_map(|(mut image, (at, bytes))| {
        if image.len() >= at + bytes.len() {
            put(&mut image, at, bytes);
        }
        image
    })
}

proptest! {
    #[test]
    fn arbitrary_disk_bytes_never_panic(
        image in arbitrary_image(),
        start in prop_oneof![0..20_000_u64, any::<u64>()],
        end in prop_oneof![0..20_000_u64, any::<u64>()],
    ) {
        let source = MemorySource::new(image.clone());
        for sector_size in SectorSize::ALL {
            read_partition(&source, start..end, sector_size);
            read_partition(&source, 0..image.len() as u64, sector_size);
        }
        read_disk(image);
    }

    #[test]
    fn changed_partition_tables_never_panic(
        sector_size in select(vec![512, 4096]),
        changes in changes(),
    ) {
        let mut image = gpt_image(sector_size);
        let fields = tables(sector_size).map(|(header, array)| [header.start..header.start + 92, array]);
        apply(&mut image, fields.as_flattened(), &changes);
        correct_checksums(&mut image, sector_size);
        read_disk(image);
    }

    #[test]
    fn changed_ntfs_volumes_never_panic(changes in changes()) {
        let mut image = ntfs();
        // The bytes that the fixups replace stay, so that the records keep passing them.
        let ends: Vec<_> = METADATA
            .iter()
            .flat_map(|part| (START + part.start..START + part.end).step_by(512))
            .map(|unit| (unit + 510, [image[unit + 510], image[unit + 511]]))
            .collect();
        let ranges = METADATA.map(|part| START + part.start..START + part.end);
        apply(&mut image, &ranges, &changes);
        for (at, bytes) in ends {
            put(&mut image, at, &bytes);
        }
        read_partition(&MemorySource::new(image), partition(PARTITION_LEN), SectorSize::B512);
    }
}
