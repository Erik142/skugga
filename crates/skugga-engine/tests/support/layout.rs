//! Where a repository holds the chunks of a backup, in the order in which a restore writes them.

use std::fs;
use std::ops::Range;
use std::path::Path;

use skugga_format::blob::BlobId;
use skugga_format::config::ChunkSize;
use skugga_format::header::ObjectId;
use skugga_format::region_map::Chunk;
use skugga_repo::reader::BlobReader;
use skugga_repo::storage::ObjectName;
use skugga_repo::{Region, Repository};

use crate::watched::Event;

/// Region maps that are restored together.
const WINDOW: usize = 16;

/// All ranges are in bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Placed {
    pub window: usize,
    pub pack: ObjectId,
    /// Where the record is in the pack.
    pub record: Range64,
    /// Where the chunk is on the disk.
    pub place: Range64,
}

/// A range that can be sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Range64 {
    pub start: u64,
    pub end: u64,
}

impl Range64 {
    pub const fn range(self) -> Range<u64> {
        self.start..self.end
    }

    pub const fn len(self) -> u64 {
        self.end - self.start
    }

    /// As positions in an image in memory.
    pub const fn bytes(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

#[derive(Default)]
pub struct Layout {
    /// The records of the region maps, by region.
    pub maps: Vec<(ObjectId, Range64)>,
    pub data: Vec<Placed>,
    /// Window and place of each zero chunk.
    pub zeros: Vec<(usize, Range64)>,
    /// The same for the unused ones.
    pub unused: Vec<(usize, Range64)>,
}

impl Layout {
    pub fn of(repository: &Repository, backup: &ObjectId) -> Self {
        let reader = repository.reader().unwrap();
        let manifest = repository.manifest(backup).unwrap();
        let sector_size = u64::from(manifest.content().disk.logical_sector_size);
        let chunk_size = ChunkSize::new(repository.chunk_size()).unwrap();
        let mut layout = Self::default();
        for (number, region) in Region::all_of(&manifest, chunk_size).enumerate() {
            let start = region.stream.first_lba * sector_size + region.start();
            layout.add_region(&reader, number / WINDOW, (region, start));
        }
        layout.data.sort();
        layout
    }

    /// `start` is the position of the region on the disk.
    fn add_region(
        &mut self,
        reader: &BlobReader<'_>,
        window: usize,
        (region, mut start): (Region<'_>, u64),
    ) {
        self.maps.push(locate(reader, region.map_id));
        let map = reader.read_blob(region.map_id).unwrap();
        let map = region.parse_map(&map).unwrap();
        for (chunk, len) in region.chunks(&map) {
            let end = start + len;
            self.add(reader, window, (chunk, Range64 { start, end }));
            start = end;
        }
    }

    fn add(&mut self, reader: &BlobReader<'_>, window: usize, (chunk, place): (&Chunk, Range64)) {
        let id = match chunk {
            Chunk::Unused => return self.unused.push((window, place)),
            Chunk::Zero => return self.zeros.push((window, place)),
            Chunk::Data(id) => id,
        };
        let (pack, record) = locate(reader, id);
        self.data.push(Placed {
            window,
            pack,
            record,
            place,
        });
    }

    /// Whether this reads a region map alone.
    pub fn is_map_read(&self, event: &Event) -> bool {
        self.maps.iter().any(|(pack, record)| {
            event.touches(*pack, &record.range()) && is_read_of(event, record)
        })
    }

    /// Whether this reads data chunks.
    pub fn is_data_read(&self, event: &Event) -> bool {
        let is_touched = |it: &Placed| event.touches(it.pack, &it.record.range());
        !self.is_map_read(event) && self.data.iter().any(is_touched)
    }

    /// Pack and range of each read of data chunks.
    pub fn data_reads(&self, events: &[Event]) -> Vec<(ObjectId, Range<u64>)> {
        let reads = events.iter().filter(|event| self.is_data_read(event));
        reads
            .map(|event| match event {
                Event::Read(ObjectName::Pack(pack), range) => (*pack, range.clone()),
                other => unreachable!("{other:?}"),
            })
            .collect()
    }

    /// The image without the data chunks that are not written, and without partition tables.
    pub fn image_of_first(&self, image: &[u8], written: usize) -> Vec<u8> {
        let mut expected = vec![0; image.len()];
        for placed in &self.data[..written] {
            let place = placed.place.bytes();
            expected[place.clone()].copy_from_slice(&image[place]);
        }
        expected
    }
}

/// The copy that is tried first.
fn locate(reader: &BlobReader<'_>, id: &BlobId) -> (ObjectId, Range64) {
    let copy = reader.first_copy(id).unwrap();
    let start = u64::from(copy.entry.offset);
    let end = start + copy.entry.info.record_len();
    (copy.pack, Range64 { start, end })
}

fn is_read_of(event: &Event, record: &Range64) -> bool {
    matches!(event, Event::Read(_, range) if *range == record.range())
}

/// Changes a byte of the content of a record.
pub fn damage(root: &Path, placed: &Placed) {
    let path = root.join(ObjectName::Pack(placed.pack).to_string());
    let mut pack = fs::read(&path).unwrap();
    pack[placed.record.start as usize + 1000] ^= 1;
    fs::write(path, pack).unwrap();
}
