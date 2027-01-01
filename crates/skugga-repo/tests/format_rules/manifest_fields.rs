//! The fields of format.md section 8.

use super::common::fixture::gpt_builder::put;
use super::edit::{DISK, EXTENT, STREAM, body, edit, rebuild_tables, remove, resize_string, set};
use super::manifest_rules::resize_writers;
use super::probe::{Field, Layout, Place, in_section};
use super::samples::{DISK_SECTORS, Sample};
use super::stream_fields::stream;
use super::values::Valid;

const INFO: (u16, usize) = (1, 0);
const THE_DISK: (u16, usize) = (DISK, 0);
const ONLY: (u16, usize) = (STREAM, 0);
const OMITTED: (u16, usize) = (5, 0);
const WRITERS: (u16, usize) = (7, 0);
const UNREADABLE: (u16, usize) = (8, 0);

const MIB: u64 = 1 << 20;
const FROM_START: &str = "Offset from the start of the stream";

pub fn layouts() -> Vec<Layout> {
    vec![
        info(),
        disk(),
        raw_extent(),
        stream(),
        omitted_list(),
        omitted_range(),
        statistics(),
        writer_list(),
        writer(),
        unreadable_list(),
        unreadable_range(),
    ]
}

pub fn place(sample: Sample, at: (u16, usize)) -> Place {
    in_section(sample, sample.content(), at)
}

/// Behind the start of a section of the sample [`Sample::Disk`], which `change` changes first.
fn changed(at: (u16, usize), start: usize, change: impl FnOnce(&mut Vec<u8>)) -> Place {
    let mut bytes = Sample::Disk.content();
    change(&mut bytes);
    let start = body(&bytes, at).start + start;
    Place::new(Sample::Disk, bytes, start)
}

fn info() -> Layout {
    let disk = place(Sample::LargeSectors, INFO);
    let image = place(Sample::Image, INFO);
    let places = [disk.clone(), image.clone()];
    // The strings "1", "ho" and "lab" start at 24.
    let string = |number: usize, start: usize| {
        let change = move |info: &mut Vec<u8>, len: usize| {
            resize_string(info, 16 + 2 * number, start, len);
        };
        let strings = disk.is(Valid::range(0, 1024));
        vec![strings.by(move |content, len| edit(content, INFO, |it| change(it, len as usize)))]
    };
    let len = "0 to 1024 [I1]";
    let kind = vec![disk.one_of(&[1]), image.one_of(&[3])];
    Layout {
        name: "Backup info",
        fields: vec![
            Field::any((0, 8), "Creation time, Unix seconds", &places),
            Field::new((8, 1), "Source kind", "1 disk, 3 disk image file", kind),
            Field::reserved((9, 7), &places),
            Field::new((16, 2), "Length of the tool version", len, string(0, 24)),
            Field::new((18, 2), "Length of the host name", len, string(1, 25)),
            Field::new((20, 2), "Length of the label", len, string(2, 27)),
            Field::reserved((22, 2), &places),
        ],
    }
}

/// The fields with the sizes of the disk and its sectors.
fn disk_sizes(small: &Place, large: &Place) -> Vec<Field> {
    let logical = large.one_of(&[512, 4096]).by(|content, size| {
        set(content, THE_DISK, 0, &(size as u32).to_le_bytes());
        if size.is_power_of_two() && (512..=8192).contains(&size) {
            rebuild_tables(content, 0);
        }
    });
    let physical = vec![
        small.is(Valid::PowersOfTwo(512, MIB)),
        large.is(Valid::PowersOfTwo(4096, MIB)),
    ];
    // The backup table ends with the last sector.
    let sectors = vec![
        small.is(Valid::range(DISK_SECTORS, u64::MAX / 512)),
        large.is(Valid::range(1000, u64::MAX / 4096)),
    ];
    let physical_text = "A power of two, from the logical sector size to 1 MiB [D2]";
    let sectors_text = "Any with which the disk holds its tables and streams";
    vec![
        Field::new(
            (0, 4),
            "Logical sector size",
            "512 or 4096 [D1]",
            vec![logical],
        ),
        Field::new((4, 4), "Physical sector size", physical_text, physical),
        Field::new((8, 8), "Total sectors", sectors_text, sectors),
    ]
}

fn disk() -> Layout {
    let small = place(Sample::Disk, THE_DISK);
    let large = place(Sample::LargeSectors, THE_DISK);
    let style = small.one_of(&[1]).unsupported(Valid::OneOf(vec![2]));
    let used = "Number of used entries in the tables [V2]";
    let mut fields = disk_sizes(&small, &large);
    let places = [small, large];
    fields.extend([
        Field::new(
            (16, 1),
            "Partition style",
            "1 GPT; 2 is reserved for MBR",
            vec![style],
        ),
        Field::reserved((17, 7), &places),
        Field::current(
            (24, 16),
            "Disk GUID",
            "That of the partition tables [V1]",
            &places,
        ),
        Field::current((40, 4), "Partition count", used, &places),
        Field::reserved((44, 4), &places),
    ]);
    Layout {
        name: "Disk",
        fields,
    }
}

/// A disk whose tables have room to grow in front of its only stream.
fn with_room_for_tables() -> Vec<u8> {
    let mut content = Sample::Image.content();
    set(&mut content, THE_DISK, 8, &10_000_u64.to_le_bytes());
    set(&mut content, ONLY, 48, &4_000_u64.to_le_bytes());
    rebuild_tables(&mut content, 0);
    content
}

/// Gives the primary table this length, if a table can have it.
fn resize_table(content: &mut Vec<u8>, len: u64) {
    const BEFORE_ENTRIES: u64 = 1024;
    let is_table = len > BEFORE_ENTRIES && len <= 2 * MIB && len.is_multiple_of(512);
    if is_table {
        rebuild_tables(content, ((len - BEFORE_ENTRIES) / 128) as u32);
    } else {
        set(content, (EXTENT, 0), 8, &(len as u32).to_le_bytes());
    }
}

fn raw_extent() -> Layout {
    let primary = place(Sample::Disk, (EXTENT, 0));
    let backup = place(Sample::Disk, (EXTENT, 1));
    let places = [primary.clone(), backup.clone()];
    let growing = in_section(Sample::Image, with_room_for_tables(), (EXTENT, 0));
    let lens = Valid::Multiples {
        step: 512,
        min: 1536,
        max: MIB,
    };
    let len = vec![
        primary.is(Valid::Current),
        backup.is(Valid::Current),
        growing.is(lens).by(resize_table),
    ];
    let role = vec![primary.one_of(&[1]), backup.one_of(&[2])];
    let offset = "0 for role 1 [E2], the start of the entries for role 2 [E4]";
    let len_text = "That of the bytes that follow, at most 1 MiB [E6]";
    let role_text = "1 = protective MBR, primary GPT header and entries; 2 = backup GPT";
    Layout {
        name: "Raw extent",
        fields: vec![
            Field::current((0, 8), "Offset on the disk", offset, &places),
            Field::new((8, 4), "Length", len_text, len),
            Field::new((12, 4), "Role", role_text, role),
        ],
    }
}

/// Keeps as many of the entries of a list as it says.
fn shorten_list(content: &mut Vec<u8>, at: (u16, usize), entry_len: usize, count: u64) {
    edit(content, at, |list| {
        put(list, 4, &(count as u32).to_le_bytes());
        list.truncate(8 + entry_len.saturating_mul(count as usize));
    });
}

fn omitted_list() -> Layout {
    let list = place(Sample::Disk, OMITTED);
    let count = list.is(Valid::range(0, 2));
    let count = count.by(|content, count| shorten_list(content, OMITTED, 24, count));
    let index = "That of a stream [O2] with content 2 [O3]";
    Layout {
        name: "Omitted ranges",
        fields: vec![
            Field::new((0, 4), "Stream index", index, vec![list.one_of(&[0])]),
            Field::new(
                (4, 4),
                "Range count",
                "As many as follow, also 0",
                vec![count],
            ),
        ],
    }
}

/// The ranges have the units 1, and 4 and 5, of 33 units and a part of one.
fn omitted_range() -> Layout {
    let [first, second] = [8, 32].map(|start| changed(OMITTED, start, |_| ()));
    let places = [first.clone(), second.clone()];
    let units = |min: u64, max: u64| Valid::Multiples {
        step: 4096,
        min: min * 4096,
        max: max * 4096,
    };
    let offsets = vec![first.is(units(0, 3)), second.is(units(2, 31))];
    let whole_units = (1..=29).map(|count| count * 4096);
    let to_the_end = whole_units.chain([29 * 4096 + 512]).collect();
    let lens = vec![first.is(units(1, 3)), second.is(Valid::OneOf(to_the_end))];
    let len = "Not 0 [O5]; the range ends at a multiple of the allocation unit or at the end of \
               the stream [O4], and inside the stream [O6]";
    let reason = "1 page file, 2 hibernation, 3 swap file, 4 shadow storage";
    Layout {
        name: "Omitted range",
        fields: vec![
            Field::new(
                (0, 8),
                FROM_START,
                "A multiple of the allocation unit [O4]",
                offsets,
            ),
            Field::new((8, 8), "Length", len, lens),
            Field::same((16, 4), "Reason", reason, (&places, Valid::range(1, 4))),
            Field::reserved((20, 4), &places),
        ],
    }
}

fn statistics() -> Layout {
    let places = [place(Sample::Disk, (6, 0))];
    Layout {
        name: "Statistics",
        fields: vec![
            Field::any((0, 8), "Used bytes", &places),
            Field::any((8, 8), "New raw bytes", &places),
            Field::any((16, 8), "New stored bytes", &places),
            Field::any((24, 8), "Duration in ms", &places),
        ],
    }
}

fn resize_writer_list(content: &mut Vec<u8>, count: u64) {
    if count <= 1000 {
        edit(content, WRITERS, |writers| {
            resize_writers(writers, count as usize)
        });
    } else {
        set(content, WRITERS, 0, &(count as u32).to_le_bytes());
    }
}

fn writer_list() -> Layout {
    let two = place(Sample::Disk, WRITERS);
    let full = changed(WRITERS, 0, |content| resize_writer_list(content, 64));
    let count = two.is(Valid::range(1, 64)).by(resize_writer_list);
    let failed = vec![two.one_of(&[2]), full.is(Valid::range(64, u32::MAX.into()))];
    let failed_text = "n; greater than n only if n = 64 [W3]";
    Layout {
        name: "Failed writers",
        fields: vec![
            Field::new(
                (0, 4),
                "Entry count n",
                "1 to 64 [W2], as many as follow",
                vec![count],
            ),
            Field::new((4, 4), "Number of writers that failed", failed_text, failed),
        ],
    }
}

fn writer() -> Layout {
    let only = changed(WRITERS, 8, |content| resize_writer_list(content, 1));
    let places = std::slice::from_ref(&only);
    let name = only.is(Valid::range(0, 1024)).by(|content, len| {
        edit(content, WRITERS, |writers| {
            resize_string(writers, 8 + 20, 8 + 24, len as usize);
        });
    });
    let code = Valid::AllBut(0);
    Layout {
        name: "Failed writer",
        fields: vec![
            Field::any((0, 16), "Class id of the writer, a GUID", places),
            Field::same(
                (16, 4),
                "Failure code (HRESULT)",
                "Not 0 [W4]",
                (places, code),
            ),
            Field::new(
                (20, 2),
                "Length m of the name in bytes",
                "0 to 1024 [W5]",
                vec![name],
            ),
            Field::reserved((22, 2), places),
        ],
    }
}

/// Of the streams with content, one has the index 0 and one 3.
fn unreadable_list() -> Layout {
    let only = changed(UNREADABLE, 0, |content| remove(content, (8, 1)));
    let count = only.is(Valid::range(1, 2));
    let count = count.by(|content, count| shorten_list(content, UNREADABLE, 16, count));
    let index = "That of a stream [U2] with content 1 or 2 [U3]";
    let count_text = "At least 1 [U4], as many as follow";
    Layout {
        name: "Unreadable ranges",
        fields: vec![
            Field::new((0, 4), "Stream index", index, vec![only.one_of(&[0, 3])]),
            Field::new((4, 4), "Range count", count_text, vec![count]),
        ],
    }
}

/// One sector at the start of a stream of 128 sectors.
fn unreadable_range() -> Layout {
    let only = changed((8, 1), 8, |_| ());
    let sectors = |min: u64, max: u64| Valid::Multiples {
        step: 512,
        min: min * 512,
        max: max * 512,
    };
    let offset = "A multiple of the logical sector size [U5]";
    let len = "A multiple of the logical sector size [U5], not 0 [U6]; the range is inside the \
               stream [U7]";
    Layout {
        name: "Unreadable range",
        fields: vec![
            Field::new((0, 8), FROM_START, offset, vec![only.is(sectors(0, 127))]),
            Field::new((8, 8), "Length", len, vec![only.is(sectors(1, 128))]),
        ],
    }
}
