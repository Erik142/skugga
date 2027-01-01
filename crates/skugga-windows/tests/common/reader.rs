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
use super::files::{FileContent, read_files};
use super::reference::ReferenceCopy;
use super::seam::Watcher;

/// A snapshot has this in its path.
const SNAPSHOT: &str = "HarddiskVolumeShadowCopy";

/// What the snapshot of one volume held.
pub struct Reference {
    pub volume: Volume,
    pub copy: ReferenceCopy,
    pub files: BTreeMap<PathBuf, FileContent>,
    /// Of the snapshot, which is gone after the backup.
    path: String,
}

pub struct ReferenceReader {
    /// Those of the backup. Only the paths of the snapshots are taken from it.
    devices: Devices,
    /// Where the content is kept.
    folder: PathBuf,
    references: Mutex<Vec<Reference>>,
}

impl ReferenceReader {
    /// `folder` is not on the disk that is backed up.
    pub fn new(devices: &Devices, folder: &Path) -> Self {
        Self {
            devices: devices.clone(),
            folder: folder.to_owned(),
            references: Mutex::default(),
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
        let copy = ReferenceCopy::take(&Device::volume(&path), content);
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
            path,
        });
    }

    fn before_release(&self) {
        for reference in &mut *self.references() {
            let started = Instant::now();
            reference.copy.look_again(&Device::volume(&reference.path));
            let unsteady = reference.copy.unsteady_units();
            let (path, time) = (&reference.path, started.elapsed());
            println!("{path}: {unsteady} units of shadow storage changed, seen in {time:?}");
        }
    }
}
