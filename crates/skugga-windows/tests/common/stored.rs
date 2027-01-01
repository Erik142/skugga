//! What a backup holds, read with nothing but its manifest, region maps and blobs.

use std::collections::{BTreeMap, HashSet};

use skugga_format::config::ChunkSize;
use skugga_format::manifest::{ManifestContent, Stream, StreamContent};
use skugga_format::region_map::{Chunk, RegionMap};
use skugga_repo::Repository;
use skugga_repo::reader::BlobReader;

use super::compare::{Comparison, Difference, compare_all};
use super::device::Device;
use super::evidence::{distance, likeness, lines};
use super::reader::Reference;
use super::reference::{RawVolume, ReferenceCopy};

/// How many differences a failed test names.
const NAMED: usize = 20;
/// How many bytes of a unit are printed.
const SHOWN: usize = 32;

/// The streams with content.
pub fn volumes(content: &ManifestContent) -> Vec<&Stream> {
    let streams = content.streams.iter();
    streams
        .filter(|stream| stream.content != StreamContent::NotStored)
        .collect()
}

/// Panics unless the stream has exactly the used units of the snapshot, with the same content.
pub fn expect_equal(repository: &Repository, stream: &Stream, reference: &Reference) {
    let found = find_differences(repository, stream, reference);
    let named: Vec<&Difference> = found.iter().take(NAMED).collect();
    assert!(found.is_empty(), "{} differences: {named:?}", found.len());
}

/// Also prints how many units of shadow storage were skipped, and everything that is known about
/// other units with another content.
pub fn find_differences(
    repository: &Repository,
    stream: &Stream,
    reference: &Reference,
) -> Vec<Difference> {
    let copy = &reference.copy;
    let shape = copy.shape();
    assert_eq!(stream.len, shape.len);
    assert_eq!(
        u64::from(stream.allocation_unit.bytes()),
        shape.cluster_size
    );
    let stored = Stored::read(repository, stream);
    let Comparison {
        differences: found,
        skipped,
    } = compare_all(copy, &stored.used, stored.contents());
    let path = &reference.path;
    println!("{path}: {skipped} clusters of shadow storage have other content, skipped");
    let units = found.iter().filter_map(|difference| match difference {
        Difference::Content(unit) => Some(*unit),
        Difference::Missing(_) | Difference::Surplus(_) => None,
    });
    let units: BTreeMap<_, _> = units.map(|it| (it, stored.unit(copy, it))).collect();
    if !units.is_empty() {
        explain(reference, &units);
    }
    found
}

/// What the backup has of one stream.
pub struct Stored<'r> {
    reader: BlobReader<'r>,
    chunk_size: u64,
    /// Of the stream.
    len: u64,
    used: Vec<u8>,
    chunks: Vec<Chunk>,
}

impl<'r> Stored<'r> {
    pub fn read(repository: &'r Repository, stream: &Stream) -> Self {
        let chunk_size = ChunkSize::new(repository.chunk_size()).unwrap();
        let reader = repository.reader().unwrap();
        let (mut used, mut chunks) = (Vec::new(), Vec::new());
        for (region, id) in stream.map_ids.iter().enumerate() {
            let shape = stream.region_shape(region, chunk_size).unwrap();
            let map = RegionMap::parse(&reader.read_blob(id).unwrap(), &shape).unwrap();
            // Every region but the last one has a multiple of 8 units.
            used.extend_from_slice(map.used());
            chunks.extend_from_slice(map.chunks());
        }
        Self {
            reader,
            chunk_size: chunk_size.bytes().into(),
            len: stream.len,
            used,
            chunks,
        }
    }

    /// The content of each chunk, in order. What is unused is zero.
    pub fn contents(&self) -> impl Iterator<Item = Vec<u8>> {
        (0..self.chunks.len()).map(|index| self.content(index))
    }

    fn content(&self, index: usize) -> Vec<u8> {
        let start = index as u64 * self.chunk_size;
        let len = (self.len - start).min(self.chunk_size);
        let content = match &self.chunks[index] {
            Chunk::Data(id) => self.reader.read_blob(id).unwrap(),
            Chunk::Unused | Chunk::Zero => vec![0; usize::try_from(len).unwrap()],
        };
        assert_eq!(content.len() as u64, len, "length of a data blob");
        content
    }

    /// A unit is not larger than a chunk.
    fn unit(&self, copy: &ReferenceCopy, unit: u64) -> Vec<u8> {
        let index = copy.place(unit).start / self.chunk_size;
        let content = self.content(usize::try_from(index).unwrap());
        copy.unit_in(index * self.chunk_size, &content, unit)
            .to_vec()
    }
}

/// Prints what is known about units that the backup has with another content.
///
/// If the snapshot returned these bytes to the backup, the snapshot changed while it was read.
/// If it did not, the backup changed them on their way to the repository.
fn explain(reference: &Reference, units: &BTreeMap<u64, Vec<u8>>) {
    let copy = &reference.copy;
    let live = Device::volume(&reference.volume.name);
    let contents: HashSet<_> = units.values().cloned().collect();
    let origins = copy.find(&contents);
    let say = |(&unit, stored): (&u64, &Vec<u8>)| {
        let place = copy.place(unit);
        let now = live.read(place.start, stored.len());
        let second = copy.second(unit);
        let returned = match reference.seen.get(&unit) {
            Some(seen) if seen == stored => "returned by the snapshot",
            Some(_) => "NOT WHAT THE SNAPSHOT RETURNED, which was also another than the first read",
            None => "NOT WHAT THE SNAPSHOT RETURNED, which was the first read",
        };
        let known = [
            ("the second read", &second[..]),
            ("the live volume now", &now),
        ];
        let origin = distance(unit, origins.get(stored).copied());
        let text = format!(
            "{returned}; stored {}; same content in {origin}; expected {}; of {}",
            likeness(stored, &known),
            likeness(&copy.first(unit), &known),
            copy.owner(unit).unwrap_or("no known file"),
        );
        (unit, text)
    };
    let (volume, path, shape) = (&reference.volume, &reference.path, copy.shape());
    println!(
        "{} units differ in {volume:?}, {path}, {shape:?}:{}",
        units.len(),
        lines(units.iter().map(say))
    );
    for (unit, stored) in first_of_each_run(units) {
        let expected = copy.first(unit);
        let (stored, expected) = (head(stored), head(&expected));
        println!("    unit {unit} starts with {stored:02x?}, expected {expected:02x?}");
    }
}

/// Of those printed, each is the start of consecutive units.
fn first_of_each_run(units: &BTreeMap<u64, Vec<u8>>) -> impl Iterator<Item = (u64, &Vec<u8>)> {
    let is_start = |unit: u64| unit == 0 || !units.contains_key(&(unit - 1));
    let starts = units.iter().filter(move |(unit, _)| is_start(**unit));
    starts.take(NAMED).map(|(unit, content)| (*unit, content))
}

fn head(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.len().min(SHOWN)]
}
