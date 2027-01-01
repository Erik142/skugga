//! The fields of a stream.

use super::common::fixture::CHUNK_SIZE;
use super::common::fixture::gpt_builder::put;
use super::edit::{DISK, STREAM, body, edit, read_u64, rebuild_tables, set};
use super::manifest_fields::place;
use super::probe::{Field, Layout, Place, Probe, in_section};
use super::samples::{Sample, one_stream};
use super::values::Valid;

const THE_DISK: (u16, usize) = (DISK, 0);
const ONLY: (u16, usize) = (STREAM, 0);
/// The streams of [`Sample::Disk`] by what is stored.
const ALL_SECTORS: (u16, usize) = (STREAM, 1);
const RESERVED: (u16, usize) = (STREAM, 2);
const NOT_STORED: (u16, usize) = (STREAM, 3);
const MIB: u64 = 1 << 20;

/// Gives the last stream of the disk, which is not stored, this length, and the disk room for it.
fn resize_last_stream(content: &mut Vec<u8>, len: u64) {
    set(content, NOT_STORED, 56, &len.to_le_bytes());
    if (512..1 << 50).contains(&len) {
        let first_lba = read_u64(content, body(content, NOT_STORED).start + 48);
        let sectors = first_lba + len / 512 + 100;
        set(content, THE_DISK, 8, &sectors.to_le_bytes());
        rebuild_tables(content, 0);
    }
}

/// Gives the stream as many maps as it says.
fn resize_maps(content: &mut Vec<u8>, count: u64) {
    edit(content, ONLY, |stream| {
        put(stream, 152, &(count as u32).to_le_bytes());
        stream.resize(160 + 32 * count.min(100) as usize, 6);
    });
}

/// An image file with a stream that is not stored.
fn image_without_content() -> Place {
    let mut bytes = Sample::Image.content();
    edit(&mut bytes, ONLY, |stream| {
        stream.truncate(160);
        put(stream, 68, &[3, 0, 255, 0]);
        stream[144..156].fill(0);
    });
    in_section(Sample::Image, bytes, ONLY)
}

const UNIT: &str = "A power of two, 512 to 2 MiB [R1], at least the logical sector size [R2]; 4096 \
                    if content is 3 [N1]";
const CONTENT: &str = "1 all sectors, 2 used units only, 3 not stored; 4 is reserved for BitLocker \
                       ciphertext";
const CONSISTENCY: &str = "With source kind 1: 1 VSS, 2 locked, 3 stable double read [Q1]. With \
                           source kind 3: 4 [Q2]. If content is 3: 0, for every source kind [Q3]";
const ENCRYPTION: &str = "0 none, 1 was BitLocker and is stored decrypted, 255 unknown; if content \
                          is 3: 0 for a Microsoft reserved partition, else 255 [N2]";
const FILE_SYSTEM: &str = "0 unknown, 1 NTFS, 2 FAT; 0 if content is 3 [N3]";
const NAME: &str = "That of the entry, also if it is not valid text";
const SERIAL: &str = "Any; 0 if content is 3 [N4]";
const REGIONS: &str = "ceil(length / (1024 x chunk size)); 0 if content is 3 [R3]";

/// The streams of the samples.
struct Streams {
    all: Place,
    reserved: Place,
    other: Place,
    image: Place,
    large: Place,
    image_without_content: Place,
}

impl Streams {
    fn new() -> Self {
        Self {
            all: place(Sample::Disk, ALL_SECTORS),
            reserved: place(Sample::Disk, RESERVED),
            other: place(Sample::Disk, NOT_STORED),
            image: place(Sample::Image, ONLY),
            large: place(Sample::LargeSectors, ONLY),
            image_without_content: image_without_content(),
        }
    }

    fn places(&self) -> Vec<Place> {
        let places = [
            &self.all,
            &self.reserved,
            &self.other,
            &self.image,
            &self.large,
        ];
        places.map(Place::clone).to_vec()
    }

    /// Adds the only value that streams without content may have.
    fn or_without_content(&self, mut stored: Vec<Probe>, value: u64) -> Vec<Probe> {
        let without = [&self.reserved, &self.other, &self.image_without_content];
        stored.extend(without.map(|it| it.one_of(&[value])));
        stored
    }
}

pub fn stream() -> Layout {
    let streams = Streams::new();
    let places = streams.places();
    let mut fields = position(&streams, &places);
    fields.extend(sizes(&streams, &places));
    fields.extend(codes(&streams));
    fields.extend(rest(&streams, &places));
    Layout {
        name: "Stream",
        fields,
    }
}

/// The fields that say which partition a stream is.
fn position(streams: &Streams, places: &[Place]) -> Vec<Field> {
    let entry = "That of the entry";
    let number = "Partition number: position in the entry array, from 1";
    // The only streams of their disks.
    let alone = [streams.large.clone(), streams.image.clone()];
    let index = (&alone[..], Valid::Any);
    vec![
        Field::same((0, 4), "Stream index", "Any, in ascending order", index),
        Field::current((4, 4), number, entry, places),
        Field::current((8, 16), "Partition type GUID", entry, places),
        Field::current((24, 16), "Unique partition GUID", entry, places),
        Field::current((40, 8), "GPT attributes", "Those of the entry", places),
        Field::current((48, 8), "First LBA", entry, places),
    ]
}

fn sizes(streams: &Streams, places: &[Place]) -> [Field; 2] {
    let lens = Valid::Multiples {
        step: 512,
        min: 512,
        max: 64 << 40,
    };
    let mut len: Vec<_> = places.iter().map(|it| it.is(Valid::Current)).collect();
    len.push(streams.other.is(lens).by(resize_last_stream));
    let units = vec![
        streams.all.is(Valid::PowersOfTwo(512, 2 * MIB)),
        streams.large.is(Valid::PowersOfTwo(4096, 2 * MIB)),
    ];
    let units = streams.or_without_content(units, 4096);
    [
        Field::new((56, 8), "Length in bytes", "That of the entry", len),
        Field::new((64, 4), "Allocation unit (cluster size)", UNIT, units),
    ]
}

/// The fields with a fixed set of values.
fn codes(streams: &Streams) -> [Field; 4] {
    let Streams {
        all,
        reserved,
        other,
        image,
        ..
    } = streams;
    let bitlocker = || Valid::OneOf(vec![4]);
    let content = vec![
        all.one_of(&[1, 2]).unsupported(bitlocker()),
        other.one_of(&[3]).unsupported(bitlocker()),
    ];
    let consistency = vec![all.one_of(&[1, 2, 3]), image.one_of(&[4])];
    let consistency = streams.or_without_content(consistency, 0);
    let encryption = vec![
        all.one_of(&[0, 1, 255]),
        reserved.one_of(&[0]),
        other.one_of(&[255]),
    ];
    let file_system = streams.or_without_content(vec![all.one_of(&[0, 1, 2])], 0);
    [
        Field::new((68, 1), "Content", CONTENT, content),
        Field::new((69, 1), "Consistency", CONSISTENCY, consistency),
        Field::new((70, 1), "Source encryption", ENCRYPTION, encryption),
        Field::new((71, 1), "File system", FILE_SYSTEM, file_system),
    ]
}

fn rest(streams: &Streams, places: &[Place]) -> [Field; 4] {
    let region = 1024 * u64::from(CHUNK_SIZE);
    let regions = [(region, 1), (region + 512, 2)].map(|(len, count)| {
        let place = in_section(Sample::Disk, one_stream(len), ONLY);
        place.one_of(&[count]).by(resize_maps)
    });
    let regions = streams.or_without_content(regions.into(), 0);
    let serial = streams.or_without_content(vec![streams.all.is(Valid::Any)], 0);
    [
        Field::current((72, 72), "GPT partition name, UTF-16LE", NAME, places),
        Field::new((144, 8), "Volume serial number", SERIAL, serial),
        Field::new((152, 4), "Region count R", REGIONS, regions),
        Field::reserved((156, 4), places),
    ]
}
