//! The reference reader: copies each snapshot of a backup while it exists.

use std::collections::BTreeMap;
use std::fs::File;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use skugga_engine::disk::Volume;
use skugga_windows::Devices;

use super::device::Device;
use super::evidence::{likeness, lines};
use super::files::{FileContent, read_files};
use super::reference::{RawVolume, ReferenceCopy, Whole};
use super::seam::{Read, Watcher};

/// A snapshot has this in its path.
const SNAPSHOT: &str = "HarddiskVolumeShadowCopy";

/// What the snapshot of one volume held.
pub struct Reference {
    pub volume: Volume,
    pub copy: ReferenceCopy,
    pub files: BTreeMap<PathBuf, FileContent>,
    /// What the backup got from the snapshot for used units, where that was not what the reference
    /// reader had read before.
    pub seen: BTreeMap<u64, Vec<u8>>,
    /// The files that the units in `seen` belong to in the snapshot.
    pub owners: BTreeMap<u64, String>,
    /// Of the snapshot, which is gone after the backup.
    pub path: String,
    /// When the reference reader began to read.
    started: Instant,
}

impl Reference {
    /// Keeps and prints what the backup has read if it differs, and asks at once again, because
    /// later the snapshot may return something else.
    fn witness(&mut self, read: &Read<'_>) {
        // The content is read from the start of a unit, unlike some metadata.
        if !read.offset.is_multiple_of(self.copy.shape().cluster_size) {
            return;
        }
        let units = self.copy.differing_used(read.offset, read.bytes);
        if units.is_empty() {
            return;
        }
        let after = self.started.elapsed();
        let again = ask_again(read);
        let new_handle = Device::volume(&self.path).read(read.offset, read.bytes.len());
        let live = Device::volume(&self.volume.name).read(read.offset, read.bytes.len());
        let say = |unit: u64| {
            let of = |bytes| self.copy.unit_in(read.offset, bytes, unit);
            let first = self.copy.first(unit);
            let got = ("the backup got", of(read.bytes));
            let first = ("the first read", &first[..]);
            let live = ("the live volume", of(&live));
            let text = format!(
                "got {}; same handles again {}; new handle {}",
                likeness(got.1, &[live]),
                likeness(of(&again), &[got, first, live]),
                likeness(of(&new_handle), &[got, first, live]),
            );
            (unit, text)
        };
        println!(
            "{}: {} units of a read of {} bytes at {} differ from the first read, {after:?} after its start:{}",
            self.path,
            units.len(),
            read.bytes.len(),
            read.offset,
            lines(units.iter().map(|&unit| say(unit)))
        );
        for unit in units {
            let content = self.copy.unit_in(read.offset, read.bytes, unit);
            self.seen.insert(unit, content.to_vec());
        }
    }

    /// Reads everything once more, and asks who owns what differed for the backup.
    fn finish(&mut self, has_all_sectors: bool) {
        let started = Instant::now();
        let snapshot = Device::volume(&self.path);
        let units: Vec<_> = self.seen.keys().copied().collect();
        self.owners = snapshot.owners(&units).into_iter().collect();
        match has_all_sectors {
            true => self.copy.look_again(&Whole::new(snapshot)),
            false => self.copy.look_again(&snapshot),
        }
        let unsteady = self.copy.unsteady_units();
        let (path, time) = (&self.path, started.elapsed());
        println!("{path}: {unsteady} units may differ, seen in {time:?}");
        if self.seen.is_empty() {
            return;
        }
        let say = |(&unit, got): (&u64, &Vec<u8>)| {
            let (first, second) = (self.copy.first(unit), self.copy.second(unit));
            let known = [("the backup got", &got[..]), ("the first read", &first[..])];
            let owner = self.owners.get(&unit).map_or("no file", String::as_str);
            let text = format!("second read {}; of {owner}", likeness(&second, &known));
            (unit, text)
        };
        println!(
            "{path}: {} units differed for the backup:{}",
            units.len(),
            lines(self.seen.iter().map(say))
        );
    }
}

/// The same request once more, with the handles of the backup.
fn ask_again(read: &Read<'_>) -> Vec<u8> {
    /// Enough for every sector size.
    const ALIGNMENT: usize = 4096;
    let len = read.bytes.len();
    let mut buffer = vec![0; len + ALIGNMENT];
    let start = buffer.as_ptr().addr().wrapping_neg() % ALIGNMENT;
    let part = &mut buffer[start..start + len];
    read.device.read_at(read.offset, part).unwrap();
    part.to_vec()
}

pub struct ReferenceReader {
    /// Those of the backup. Only the paths of the snapshots are taken from it.
    devices: Devices,
    /// Where the content is kept.
    folder: PathBuf,
    /// Whether the free space is copied too.
    has_all_sectors: bool,
    references: Mutex<Vec<Reference>>,
}

impl ReferenceReader {
    /// `folder` is not on the disk that is backed up.
    pub fn new(devices: &Devices, folder: &Path) -> Self {
        Self {
            devices: devices.clone(),
            folder: folder.to_owned(),
            has_all_sectors: false,
            references: Mutex::default(),
        }
    }

    /// For a backup that stores the free space too.
    pub fn of_all_sectors(devices: &Devices, folder: &Path) -> Self {
        Self {
            has_all_sectors: true,
            ..Self::new(devices, folder)
        }
    }

    /// Those since the last call, in the order of the volumes on the disk.
    pub fn take_references(&self) -> Vec<Reference> {
        mem::take(&mut *self.references())
    }

    fn references(&self) -> MutexGuard<'_, Vec<Reference>> {
        self.references.lock().unwrap()
    }
}

impl Watcher for ReferenceReader {
    fn created(&self, volume: &Volume) {
        let started = Instant::now();
        let opened = self.devices.opened();
        // The backup has just opened it.
        let path = opened.into_iter().next_back().unwrap().path;
        assert!(path.contains(SNAPSHOT), "{path}");
        let mut references = self.references();
        let name = format!("copy-{}-{}", volume.offset, references.len());
        let content = File::create_new(self.folder.join(name)).unwrap();
        let snapshot = Device::volume(&path);
        let copy = match self.has_all_sectors {
            true => ReferenceCopy::take(&Whole::new(snapshot), content),
            false => ReferenceCopy::take(&snapshot, content),
        };
        let copied = started.elapsed();
        let files = read_files(Path::new(&path));
        let (shape, used) = (copy.shape(), copy.used_units());
        println!(
            "{path}: {shape:?}, {used} units used, {} files",
            files.len()
        );
        println!(
            "copied in {copied:?}, files read at {:?}",
            started.elapsed()
        );
        references.push(Reference {
            volume: volume.clone(),
            copy,
            files,
            seen: BTreeMap::new(),
            owners: BTreeMap::new(),
            path,
            started,
        });
    }

    fn read(&self, read: &Read<'_>) {
        let mut references = self.references();
        let reference = references.iter_mut().find(|it| it.volume == *read.volume);
        reference.unwrap().witness(read);
    }

    fn before_release(&self) {
        let mut references = self.references();
        let references = references.iter_mut();
        references.for_each(|it| it.finish(self.has_all_sectors));
    }
}
