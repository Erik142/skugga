//! The snapshots of a volume, as Windows lists them.

use std::env;
use std::path::{Path, PathBuf};

use super::vhdx::names::VolumeName;
use super::vhdx::queries::{Query, snapshots_of};

/// Asks about one volume of the harness.
#[derive(Clone)]
pub struct Listing {
    volume: VolumeName,
    /// Written by each question. Two must not be asked at the same time.
    log: PathBuf,
}

impl Listing {
    /// `root` is the root folder of the volume, by its GUID. `folder` is that of the test.
    pub fn new(root: &Path, folder: &Path) -> Self {
        Self {
            volume: VolumeName::parse(root.to_str().unwrap()).unwrap(),
            log: folder.join("snapshots.log"),
        }
    }

    /// The id of each snapshot that the volume has now.
    pub fn ids(&self) -> Vec<String> {
        let list = Query::Snapshots.run(&self.log, |name| env::var(name).ok());
        snapshots_of(&list.unwrap(), &self.volume).unwrap()
    }
}
