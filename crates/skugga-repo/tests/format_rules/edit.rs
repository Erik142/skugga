//! Changing the content of a file without the code under test. A content is a file without its
//! trailer.

use std::ops::Range;

use skugga_format::header::HEADER_LEN;

use super::common::fixture::gpt_builder::{ENTRIES_CRC, Entry, GptImage, crc32, put, seal_header};

/// Length of a section header.
pub const SECTION: usize = 16;
pub const DISK: u16 = 2;
pub const EXTENT: u16 = 3;
pub const STREAM: u16 = 4;
/// Length of the fixed part of a raw extent.
pub const EXTENT_FIXED: usize = 16;
/// The entries of a partition table, in the samples with sectors of 512 bytes.
const ENTRY_LEN: usize = 128;
const SECTOR: usize = 512;

pub fn read_u64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

pub fn read_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

/// Tags and bodies of all sections.
fn sections(content: &[u8]) -> Vec<(u16, Range<usize>)> {
    let mut sections = Vec::new();
    let mut at = HEADER_LEN;
    while at < content.len() {
        let start = at + SECTION;
        let end = start + read_u64(content, at + 8) as usize;
        let tag = u16::from_le_bytes([content[at], content[at + 1]]);
        sections.push((tag, start..end));
        at = end.next_multiple_of(8);
    }
    sections
}

/// The body of a section, counted from 0 among those with its tag.
pub fn body(content: &[u8], (tag, number): (u16, usize)) -> Range<usize> {
    let mut bodies = sections(content).into_iter().filter(|it| it.0 == tag);
    bodies.nth(number).expect("the section exists").1
}

pub fn count(content: &[u8], tag: u16) -> usize {
    sections(content).iter().filter(|it| it.0 == tag).count()
}

/// Header, body and padding.
fn whole(body: &Range<usize>) -> Range<usize> {
    body.start - SECTION..body.end.next_multiple_of(8)
}

pub fn section(tag: u16, critical: bool, body: &[u8]) -> Vec<u8> {
    let mut bytes = tag.to_le_bytes().to_vec();
    bytes.extend([u8::from(critical), 0, 0, 0, 0, 0]);
    bytes.extend((body.len() as u64).to_le_bytes());
    bytes.extend(body);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes
}

/// Changes a body, whose length may become another one.
pub fn edit(content: &mut Vec<u8>, at: (u16, usize), change: impl FnOnce(&mut Vec<u8>)) {
    let old = body(content, at);
    let mut new = content[old.clone()].to_vec();
    change(&mut new);
    let critical = content[old.start - SECTION + 2] == 1;
    content.splice(whole(&old), section(at.0, critical, &new));
}

pub fn remove(content: &mut Vec<u8>, at: (u16, usize)) {
    content.drain(whole(&body(content, at)));
}

/// Puts a copy of a section behind it, changed by `change`.
pub fn repeat(content: &mut Vec<u8>, at: (u16, usize), change: impl FnOnce(&mut [u8])) {
    let place = whole(&body(content, at));
    let mut copy = content[place.clone()].to_vec();
    change(&mut copy[SECTION..]);
    content.splice(place.end..place.end, copy);
}

/// Writes into the body of a section.
pub fn set(content: &mut [u8], at: (u16, usize), offset: usize, value: &[u8]) {
    let start = body(content, at).start;
    put(content, start + offset, value);
}

/// Gives a string or a list another length: it is at `start`, and its length of two bytes at
/// `length_at`.
pub fn resize_string(body: &mut Vec<u8>, length_at: usize, start: usize, len: usize) {
    let old = usize::from(u16::from_le_bytes([body[length_at], body[length_at + 1]]));
    body.splice(start..start + old, vec![b'x'; len]);
    put(body, length_at, &(len as u16).to_le_bytes());
}

/// Writes into a header of the partition tables and corrects its checksum.
pub fn set_gpt_header(content: &mut [u8], copy: usize, field: usize, value: &[u8]) {
    let extent = body(content, (EXTENT, copy));
    let start = match copy {
        0 => extent.start + EXTENT_FIXED + SECTOR,
        _ => extent.end - SECTOR,
    };
    let header = &mut content[start..start + SECTOR];
    put(header, field, value);
    seal_header(header);
}

pub fn set_gpt_headers(content: &mut [u8], field: usize, value: &[u8]) {
    for copy in [0, 1] {
        set_gpt_header(content, copy, field, value);
    }
}

/// Writes into an entry of both partition tables, which have `count` entries, and corrects the
/// checksums. Entries count from 0.
pub fn set_gpt_entry(content: &mut [u8], (entry, count): (usize, usize), field: usize, value: u64) {
    let mut crc = 0;
    for copy in [0, 1] {
        let extent = body(content, (EXTENT, copy)).start + EXTENT_FIXED;
        let start = extent + if copy == 0 { 2 * SECTOR } else { 0 };
        put(
            content,
            start + entry * ENTRY_LEN + field,
            &value.to_le_bytes(),
        );
        crc = crc32(&content[start..start + count * ENTRY_LEN]);
    }
    set_gpt_headers(content, ENTRIES_CRC, &crc.to_le_bytes());
}

/// Builds the partition tables anew from what the streams say, with at least `entries` entries.
pub fn rebuild_tables(content: &mut Vec<u8>, entries: u32) {
    let disk = content[body(content, (DISK, 0))].to_vec();
    let sector = read_u32(&disk, 0);
    let mut table = Vec::new();
    for number in 0..count(content, STREAM) {
        let stream = &content[body(content, (STREAM, number))];
        let position = read_u32(stream, 4) as usize;
        table.resize(table.len().max(position), None);
        table[position - 1] = Some(Entry {
            type_guid: stream[8..24].try_into().unwrap(),
            guid: stream[24..40].try_into().unwrap(),
            first_lba: read_u64(stream, 48),
            last_lba: read_u64(stream, 48) + read_u64(stream, 56) / u64::from(sector) - 1,
            attributes: read_u64(stream, 40),
            name: stream[72..144].try_into().unwrap(),
        });
    }
    let mut image = GptImage::new(sector as usize, read_u64(&disk, 8), table);
    image.disk_guid = disk[24..40].try_into().unwrap();
    image.entry_count = entries.max(image.entries.len() as u32);
    for (copy, (offset, bytes)) in image.extents().into_iter().enumerate() {
        edit(content, (EXTENT, copy), |body| {
            body.splice(EXTENT_FIXED.., bytes);
            put(body, 0, &offset.to_le_bytes());
            let len = (body.len() - EXTENT_FIXED) as u32;
            put(body, 8, &len.to_le_bytes());
        });
    }
}
