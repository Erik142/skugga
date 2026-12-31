//! Reading the partitions and partition tables of a disk image (disk-layout FR-01, 02, 06).

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;

use skugga_engine::source::Provenance;
use std::io;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;

use gpt_builder::{
    ALTERNATE_LBA, ENTRIES_LBA, ENTRY_COUNT, ENTRY_SIZE, Entry, GptImage, HEADER_SIZE, name, put,
    seal_header,
};
use skugga_engine::Error;
use skugga_engine::layout::DiskLayout;
use skugga_engine::source::{BlockSource, MemorySource};
use skugga_format::gpt::{Partition, SectorSize, TableCopy};
use skugga_format::manifest::ExtentRole;

/// 4 MiB with 512-byte sectors.
const SECTORS: u64 = 8192;
const LAST: u64 = SECTORS - 1;

fn entry(seed: u8, sectors: Range<u64>) -> Entry {
    Entry {
        type_guid: [seed; 16],
        guid: [seed + 1; 16],
        first_lba: sectors.start,
        last_lba: sectors.end - 1,
        attributes: u64::from(seed) << 56 | 1,
        name: name("Datenträger"),
    }
}

fn one_partition(sector_size: usize, sectors: u64) -> GptImage {
    GptImage::new(sector_size, sectors, vec![Some(entry(1, 40..60))])
}

fn read(image: Vec<u8>) -> Result<DiskLayout, Error> {
    DiskLayout::read(&MemorySource::new(image), None)
}

#[test]
fn reads_partitions_of_gpt_image() {
    let mut last = entry(5, 200..201);
    last.name = name("exactly thirty-six UTF-16 units long");
    assert_ne!(last.name[70], 0);
    let entries = vec![
        Some(entry(1, 100..200)),
        None,
        Some(entry(3, 40..90)),
        Some(last),
    ];
    let image = GptImage::new(512, SECTORS, entries.clone());

    let gpt = read(image.build()).unwrap().gpt;

    assert_eq!(gpt.disk_guid, image.disk_guid);
    let expected = |number, sectors: u64| {
        let entry = entries[number as usize - 1].unwrap();
        Partition {
            number,
            type_guid: entry.type_guid,
            guid: entry.guid,
            attributes: entry.attributes,
            first_lba: entry.first_lba,
            len: sectors * 512,
            name: entry.name,
        }
    };
    assert_eq!(
        gpt.partitions,
        [expected(1, 100), expected(3, 50), expected(4, 1)]
    );
}

#[test]
fn detects_sector_size_from_gpt_position() {
    for (bytes, expected) in [(512, SectorSize::B512), (4096, SectorSize::B4096)] {
        let gpt = read(one_partition(bytes, 128).build()).unwrap().gpt;
        assert_eq!(gpt.sector_size, expected);
        assert_eq!(gpt.partitions[0].len, 20 * bytes as u64);
    }
}

#[test]
fn stated_sector_size_is_the_only_one_examined() {
    let source = MemorySource::new(one_partition(4096, 128).build());

    let layout = DiskLayout::read(&source, Some(4096)).unwrap();
    assert_eq!(layout.gpt.sector_size, SectorSize::B4096);

    assert!(DiskLayout::read(&source, Some(512)).is_err());
    let impossible = DiskLayout::read(&source, Some(1024));
    assert!(
        matches!(impossible, Err(Error::InvalidArgument { .. })),
        "{impossible:?}"
    );
}

#[test]
fn returns_gpt_tables_verbatim() {
    // Sector size, entry count, sectors of the entry array. Six entries end inside a sector.
    for (sector_size, entry_count, array) in [(512, 128, 32), (512, 6, 2), (4096, 128, 4)] {
        let case = format!("{sector_size} bytes, {entry_count} entries");
        let mut builder = one_partition(sector_size, 128);
        builder.entry_count = entry_count;
        builder.reserved = 0xA5;
        let image = builder.build();
        let backup_start = (128 - 1 - array) * sector_size;

        let [primary, backup] = read(image.clone()).unwrap().raw_extents;

        assert_eq!(primary.role, ExtentRole::Primary, "{case}");
        assert_eq!(primary.offset, 0, "{case}");
        assert!(
            primary.bytes == image[..(2 + array) * sector_size],
            "{case}"
        );
        assert_eq!(backup.role, ExtentRole::Backup, "{case}");
        assert_eq!(backup.offset, backup_start as u64, "{case}");
        assert!(backup.bytes == image[backup_start..], "{case}");
    }
}

/// Records each read as offset and length, and fails the one with the given number.
struct Observed {
    inner: MemorySource,
    fail: Option<usize>,
    reads: Mutex<Vec<(u64, usize)>>,
}

impl Observed {
    fn new(image: Vec<u8>, fail: Option<usize>) -> Self {
        Self {
            inner: MemorySource::new(image),
            fail,
            reads: Mutex::default(),
        }
    }
}

impl BlockSource for Observed {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut reads = self.reads.lock().unwrap();
        reads.push((offset, buf.len()));
        if self.fail == Some(reads.len() - 1) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.inner.read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        self.inner.check_unchanged()
    }

    fn provenance(&self) -> Provenance {
        self.inner.provenance()
    }

    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        self.inner.expect_outside(repository)
    }
}

#[test]
fn failed_read_is_reported_with_its_offset() {
    let image = one_partition(512, SECTORS).build();
    let complete = Observed::new(image.clone(), None);
    DiskLayout::read(&complete, None).unwrap();
    let reads = complete.reads.into_inner().unwrap();
    // Both headers and both tables.
    assert!(reads.len() >= 4, "{reads:?}");

    for (number, (expected, _)) in reads.into_iter().enumerate() {
        let result = DiskLayout::read(&Observed::new(image.clone(), Some(number)), None);
        assert!(
            matches!(&result, Err(Error::Source { offset, source })
                if *offset == expected && source.kind() == io::ErrorKind::TimedOut),
            "read {number} at {expected}: {result:?}"
        );
    }
}

#[derive(Debug, PartialEq)]
enum Refusal {
    Unsupported,
    Invalid(TableCopy),
}

#[test]
fn header_values_out_of_range_are_refused_before_the_tables_are_read() {
    use Refusal::{Invalid, Unsupported};
    use TableCopy::{Backup, Primary};
    let max_u32 = &u32::MAX.to_le_bytes()[..];
    let max_u64 = &u64::MAX.to_le_bytes()[..];
    // Sector of the header, field, value, expected refusal.
    let rows = [
        (1, HEADER_SIZE, &91_u32.to_le_bytes()[..], Invalid(Primary)),
        (1, HEADER_SIZE, &513_u32.to_le_bytes(), Invalid(Primary)),
        (1, HEADER_SIZE, max_u32, Invalid(Primary)),
        (1, ENTRY_SIZE, &0_u32.to_le_bytes(), Invalid(Primary)),
        (1, ENTRY_SIZE, &64_u32.to_le_bytes(), Invalid(Primary)),
        (1, ENTRY_SIZE, &384_u32.to_le_bytes(), Invalid(Primary)),
        (1, ENTRY_SIZE, &8192_u32.to_le_bytes(), Invalid(Primary)),
        (1, ENTRY_COUNT, max_u32, Invalid(Primary)),
        (1, ENTRY_COUNT, &8192_u32.to_le_bytes(), Unsupported),
        (1, ENTRIES_LBA, &1_u64.to_le_bytes(), Invalid(Primary)),
        (1, ENTRIES_LBA, &LAST.to_le_bytes(), Invalid(Primary)),
        (1, ENTRIES_LBA, max_u64, Invalid(Primary)),
        (1, ALTERNATE_LBA, &SECTORS.to_le_bytes(), Invalid(Backup)),
        (1, ALTERNATE_LBA, max_u64, Invalid(Backup)),
        (LAST, HEADER_SIZE, max_u32, Invalid(Backup)),
        (LAST, ENTRY_SIZE, &0_u32.to_le_bytes(), Invalid(Backup)),
        (LAST, ENTRY_COUNT, max_u32, Invalid(Backup)),
        (LAST, ENTRIES_LBA, &40_u64.to_le_bytes(), Unsupported),
        (LAST, ENTRIES_LBA, &LAST.to_le_bytes(), Invalid(Backup)),
        (LAST, ENTRIES_LBA, max_u64, Invalid(Backup)),
    ];
    for (sector, field, value, expected) in rows {
        assert_refused_early(sector, field, value, expected);
    }
}

/// Changes a field, corrects the checksum, and checks that no more than a sector is read at once.
#[track_caller]
fn assert_refused_early(sector: u64, field: usize, value: &[u8], expected: Refusal) {
    let case = format!("sector {sector}, field {field}, value {value:?}");
    let mut image = one_partition(512, SECTORS).build();
    let start = sector as usize * 512;
    let header = &mut image[start..start + 512];
    put(header, field, value);
    seal_header(header);
    let source = Observed::new(image, None);

    let refusal = match DiskLayout::read(&source, None) {
        Err(Error::Unsupported { .. }) => Refusal::Unsupported,
        Err(Error::InvalidTable { table, .. }) => Refusal::Invalid(table),
        other => panic!("{case}: {other:?}"),
    };

    assert_eq!(refusal, expected, "{case}");
    let reads = source.reads.into_inner().unwrap();
    assert!(
        reads.iter().all(|&(_, len)| len <= 512),
        "{case}: {reads:?}"
    );
}
