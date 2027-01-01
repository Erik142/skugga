//! A copy of what a snapshot held, for comparisons after the snapshot is gone.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;

/// How much is read at once.
pub const WINDOW: usize = 1 << 20;
/// To find out quickly whether a window is zero.
pub static ZEROS: [u8; WINDOW] = [0; WINDOW];
/// How many wrong units a failed test names.
const NAMED: usize = 20;
/// Every file that Windows keeps snapshots in is in this folder, and has this id in its name. Both
/// are in lower case.
const SHADOW_STORAGE_FOLDER: &str = r"\system volume information\";
const SHADOW_STORAGE_ID: &str = "{3808876b-c176-4e48-b7ae-04046e6cc752}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// Of the partition, in bytes.
    pub len: u64,
    /// In bytes.
    pub cluster_size: u64,
    /// The whole ones that the file system has.
    pub clusters: u64,
}

/// An NTFS volume or snapshot, read without the code of the backup.
pub trait RawVolume {
    fn shape(&self) -> Shape;

    /// One bit for each cluster, least significant bit first. A set bit means used.
    fn bitmap(&self) -> Vec<u8>;

    /// Both are multiples of the sector size.
    fn read(&self, offset: u64, len: usize) -> Vec<u8>;

    /// The path of the file that each of these clusters belongs to. One that belongs to no file
    /// is left out.
    fn owners(&self, clusters: &[u64]) -> Vec<(u64, String)>;

    /// Whether a snapshot goes on holding what this unit had at first. Windows promises that only
    /// for what was used.
    fn is_kept(&self, _unit: u64) -> bool {
        true
    }
}

/// A volume or snapshot whose free clusters count as used.
pub struct Whole<V> {
    volume: V,
    bitmap: Vec<u8>,
}

impl<V: RawVolume> Whole<V> {
    pub fn new(volume: V) -> Self {
        let bitmap = volume.bitmap();
        Self { volume, bitmap }
    }
}

impl<V: RawVolume> RawVolume for Whole<V> {
    fn shape(&self) -> Shape {
        self.volume.shape()
    }

    fn bitmap(&self) -> Vec<u8> {
        vec![0xFF; self.bitmap.len()]
    }

    fn read(&self, offset: u64, len: usize) -> Vec<u8> {
        self.volume.read(offset, len)
    }

    fn owners(&self, clusters: &[u64]) -> Vec<(u64, String)> {
        self.volume.owners(clusters)
    }

    fn is_kept(&self, unit: u64) -> bool {
        unit >= self.shape().clusters || is_set(&self.bitmap, unit)
    }
}

/// The used clusters of a volume, and everything after the last whole one. A *unit* is a cluster
/// or what follows the last one, in pieces of the same size.
pub struct ReferenceCopy {
    shape: Shape,
    bitmap: Vec<u8>,
    /// The windows that are not zero.
    content: File,
    /// Where each window is in `content`. `None` if all its used units are zero.
    places: Vec<Option<u64>>,
    /// Those of which the snapshot itself did not keep the content, with what they held when it was
    /// read again.
    unsteady: BTreeMap<u64, Vec<u8>>,
    /// The files of those units that Windows was asked about.
    owners: BTreeMap<u64, String>,
}

impl ReferenceCopy {
    /// `content` is empty, and open for reading and writing.
    pub fn take(volume: &impl RawVolume, mut content: File) -> Self {
        let shape = volume.shape();
        let (len, cluster_size) = (shape.len, shape.cluster_size);
        assert!((WINDOW as u64).is_multiple_of(cluster_size), "{shape:?}");
        assert!(shape.clusters * cluster_size <= len, "{shape:?}");
        let bitmap = volume.bitmap();
        assert_eq!(bitmap.len() as u64, shape.clusters.div_ceil(8));
        let mut copy = Self {
            shape,
            bitmap,
            content: content.try_clone().unwrap(),
            places: Vec::new(),
            unsteady: BTreeMap::new(),
            owners: BTreeMap::new(),
        };
        let windows = copy.windows().map(|range| copy.used_part(volume, range));
        copy.places = windows.map(|it| append(&mut content, &it?)).collect();
        copy
    }

    /// Finds out which files these units belong to, while the snapshot exists.
    pub fn ask_owners(&mut self, volume: &impl RawVolume, units: &[u64]) {
        self.owners.extend(volume.owners(units));
    }

    /// Reads the snapshot once more, right before it is released. The only used clusters that
    /// may differ from the first time are those of the files that Windows keeps snapshots in:
    /// it goes on writing to those, and does not keep their old content. In a [`Whole`] volume, the
    /// free clusters may differ too.
    ///
    /// Panics if any other differs, because then there is nothing that a backup could equal.
    pub fn look_again(&mut self, volume: &impl RawVolume) {
        assert_eq!(volume.shape(), self.shape);
        assert!(volume.bitmap() == self.bitmap, "another bitmap");
        let changed = self.windows().filter_map(|range| {
            let now = self.used_part(volume, range.clone())?;
            let units = self.differing(range.start, &now).into_iter();
            let with_content = units.map(|it| (it, self.unit_in(range.start, &now, it).to_vec()));
            Some(with_content.collect::<Vec<_>>())
        });
        let (mut changed, free): (BTreeMap<_, _>, BTreeMap<_, _>) = changed
            .flatten()
            .partition(|(unit, _)| volume.is_kept(*unit));
        println!("{} units changed in the snapshot", changed.len());
        let units: Vec<_> = changed.keys().copied().collect();
        self.ask_owners(volume, &units);
        let wrong = units.into_iter().filter(|&it| !self.is_shadow_storage(it));
        let wrong: Vec<_> = wrong.collect();
        let named = wrong.iter().take(NAMED).map(|&it| (it, self.owner(it)));
        let named: Vec<_> = named.collect();
        assert!(
            wrong.is_empty(),
            "{} of other files: {named:?}",
            wrong.len()
        );
        changed.extend(free);
        self.unsteady = changed;
    }

    pub const fn shape(&self) -> Shape {
        self.shape
    }

    /// Everything after the last whole cluster counts as used.
    pub fn is_used(&self, unit: u64) -> bool {
        unit >= self.shape.clusters || is_set(&self.bitmap, unit)
    }

    /// Whether the snapshot itself did not keep the content of the unit.
    pub fn is_unsteady(&self, unit: u64) -> bool {
        self.unsteady.contains_key(&unit)
    }

    /// Only known for the units that Windows was asked about.
    pub fn owner(&self, unit: u64) -> Option<&str> {
        self.owners.get(&unit).map(String::as_str)
    }

    /// Whether Windows said that a file of its shadow storage has the unit. What a snapshot returns
    /// for it can be another thing each time.
    pub fn is_shadow_storage(&self, unit: u64) -> bool {
        self.owner(unit).is_some_and(is_shadow_storage)
    }

    pub fn unsteady_units(&self) -> usize {
        self.unsteady.len()
    }

    pub const fn units(&self) -> u64 {
        self.shape.len.div_ceil(self.shape.cluster_size)
    }

    pub fn used_units(&self) -> u64 {
        (0..self.units()).filter(|&it| self.is_used(it)).count() as u64
    }

    /// The units that lie at least partly in these bytes.
    pub const fn units_of(&self, bytes: &Range<u64>) -> Range<u64> {
        let size = self.shape.cluster_size;
        bytes.start / size..bytes.end.div_ceil(size)
    }

    /// Content of the snapshot, in which all that is unused is zero.
    pub fn read(&self, offset: u64, len: usize) -> Vec<u8> {
        assert!(offset + len as u64 <= self.shape.len);
        let mut bytes = vec![0; len];
        let mut rest = &mut bytes[..];
        let mut position = offset;
        while !rest.is_empty() {
            // Less than `WINDOW`.
            let inside = position as usize % WINDOW;
            let (part, after) = rest.split_at_mut(rest.len().min(WINDOW - inside));
            self.read_within_window(position, part);
            position += part.len() as u64;
            rest = after;
        }
        bytes
    }

    /// Leaves `part` as it is if nothing of the window is kept.
    fn read_within_window(&self, position: u64, part: &mut [u8]) {
        let window = WINDOW as u64;
        let place = self.places[usize::try_from(position / window).unwrap()];
        if let Some(place) = place {
            let mut content = &self.content;
            let start = SeekFrom::Start(place + position % window);
            content.seek(start).unwrap();
            content.read_exact(part).unwrap();
        }
    }

    /// The used units whose content is not as in `bytes`, which start at `offset`, the start of
    /// a unit.
    pub fn differing(&self, offset: u64, bytes: &[u8]) -> Vec<u64> {
        let expected = self.read(offset, bytes.len());
        if expected == bytes {
            return Vec::new();
        }
        let size = self.shape.cluster_size;
        assert!(offset.is_multiple_of(size));
        let size = usize::try_from(size).unwrap();
        let pairs = expected.chunks(size).zip(bytes.chunks(size));
        let units = (offset / self.shape.cluster_size..).zip(pairs);
        units
            .filter(|(_, (expected, found))| expected != found)
            .map(|(unit, _)| unit)
            .collect()
    }

    /// As [`Self::differing`], for bytes that still have what the unused units hold.
    pub fn differing_used(&self, offset: u64, bytes: &[u8]) -> Vec<u64> {
        let mut bytes = bytes.to_vec();
        self.clear_unused(offset, &mut bytes);
        self.differing(offset, &bytes)
    }

    /// The position of a unit in the volume.
    pub fn place(&self, unit: u64) -> Range<u64> {
        let start = unit * self.shape.cluster_size;
        start..self.shape.len.min(start + self.shape.cluster_size)
    }

    /// The content of one unit, within bytes that start at `offset`.
    pub fn unit_in<'a>(&self, offset: u64, bytes: &'a [u8], unit: u64) -> &'a [u8] {
        let place = self.place(unit);
        let start = usize::try_from(place.start - offset).unwrap();
        let len = usize::try_from(place.end - place.start).unwrap();
        &bytes[start..bytes.len().min(start + len)]
    }

    /// What a used unit held when the snapshot was read for the first time.
    pub fn first(&self, unit: u64) -> Vec<u8> {
        let place = self.place(unit);
        self.read(
            place.start,
            usize::try_from(place.end - place.start).unwrap(),
        )
    }

    /// What a used unit held right before the snapshot was released.
    pub fn second(&self, unit: u64) -> Vec<u8> {
        let changed = self.unsteady.get(&unit).cloned();
        changed.unwrap_or_else(|| self.first(unit))
    }

    /// The first used unit that held each of these contents, if there is one.
    pub fn find(&self, wanted: &HashSet<Vec<u8>>) -> HashMap<Vec<u8>, u64> {
        let size = usize::try_from(self.shape.cluster_size).unwrap();
        let kept = self.windows().zip(&self.places);
        let kept = kept.filter(|(_, place)| place.is_some());
        let found = kept.flat_map(|(range, _)| {
            let len = usize::try_from(range.end - range.start).unwrap();
            let bytes = self.read(range.start, len);
            let units = bytes.chunks(size).zip(self.units_of(&range));
            let found = units.filter(|(content, _)| wanted.contains(*content));
            let found = found.map(|(content, unit)| (content.to_vec(), unit));
            found.collect::<Vec<_>>()
        });
        let found: Vec<_> = found.collect();
        // The last one of each content stays.
        found.into_iter().rev().collect()
    }

    /// The ranges of bytes that are read at once.
    fn windows(&self) -> impl Iterator<Item = Range<u64>> + use<> {
        let len = self.shape.len;
        let starts = (0..len).step_by(WINDOW);
        starts.map(move |start| start..len.min(start + WINDOW as u64))
    }

    /// The content with zeros for what is unused, or `None` if nothing is used.
    fn used_part(&self, volume: &impl RawVolume, range: Range<u64>) -> Option<Vec<u8>> {
        let units = self.units_of(&range);
        if !units.into_iter().any(|unit| self.is_used(unit)) {
            return None;
        }
        let len = usize::try_from(range.end - range.start).unwrap();
        let mut bytes = volume.read(range.start, len);
        assert_eq!(bytes.len(), len);
        self.clear_unused(range.start, &mut bytes);
        Some(bytes)
    }

    /// `offset` is the start of a unit.
    fn clear_unused(&self, offset: u64, bytes: &mut [u8]) {
        let size = self.shape.cluster_size;
        let units = offset / size..;
        let contents = units.zip(bytes.chunks_mut(usize::try_from(size).unwrap()));
        let unused = contents.filter(|(unit, _)| !self.is_used(*unit));
        unused.for_each(|(_, content)| content.fill(0));
    }
}

/// Returns where the window starts in `content`, or `None` if it is zero and not written.
fn append(content: &mut File, window: &[u8]) -> Option<u64> {
    if *window == ZEROS[..window.len()] {
        return None;
    }
    let start = content.stream_position().unwrap();
    content.write_all(window).unwrap();
    Some(start)
}

/// `owner` is a path as [`RawVolume::owners`] gives it.
pub fn is_shadow_storage(owner: &str) -> bool {
    let owner = owner.to_ascii_lowercase();
    let name = owner.strip_prefix(SHADOW_STORAGE_FOLDER);
    name.is_some_and(|name| name.contains(SHADOW_STORAGE_ID))
}

pub fn is_set(bitmap: &[u8], index: u64) -> bool {
    bitmap[usize::try_from(index / 8).unwrap()] >> (index % 8) & 1 != 0
}
