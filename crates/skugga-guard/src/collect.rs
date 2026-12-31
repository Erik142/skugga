//! Collects the facts about one disk, within a time limit.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use std::{fs, thread};

use skugga_os::{BackingImage, DiskDescription, DiskGeometry, DiskLayout};

use crate::facts::{Answer, BackingFile, BusType, DiskFacts, Facts, NoAnswer, Places};
use crate::ledger::{Entry, FileIdentity};

/// How long a decision may take in all (NFR-02).
const LIMIT: Duration = Duration::from_secs(5);

/// What is asked about an open disk. A test answers it without a disk.
pub(crate) trait Disk: Send + Sync + 'static {
    fn number(&self) -> io::Result<u32>;
    fn description(&self) -> io::Result<DiskDescription>;
    fn geometry(&self) -> io::Result<DiskGeometry>;
    /// The size from another query than [`Self::geometry`].
    fn size(&self) -> io::Result<u64>;
    /// The sector size from another query than [`Self::geometry`].
    fn sector_size(&self) -> io::Result<u32>;
    fn layout(&self) -> io::Result<DiskLayout>;
    /// Empty if it is no virtual disk.
    fn backing_images(&self) -> io::Result<Vec<BackingImage>>;
    /// The ledger of the computer that has the disk.
    fn ledger(&self) -> Vec<Entry>;
}

/// When a decision must have been made.
pub(crate) struct Deadline(Instant);

impl Deadline {
    pub(crate) fn start() -> Self {
        Self(Instant::now() + LIMIT)
    }

    /// Fails if the answer does not come in time. The question then keeps its thread, because
    /// nothing can stop a call into a driver, and later questions are not asked.
    pub(crate) fn ask<T: Send + 'static>(
        &self,
        question: impl FnOnce() -> T + Send + 'static,
    ) -> Answer<T> {
        let left = self.0.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(NoAnswer::TimedOut);
        }
        let (sender, receiver) = mpsc::channel();
        // Sending fails only if nobody waits for the answer any more.
        let answer = move || drop(sender.send(question()));
        let started = thread::Builder::new().spawn(answer);
        started.map_err(|error| NoAnswer::from(&error))?;
        receiver.recv_timeout(left).map_err(|error| match error {
            RecvTimeoutError::Timeout => NoAnswer::TimedOut,
            RecvTimeoutError::Disconnected => NoAnswer::Failed(None),
        })
    }

    /// `asked` is what the query is about.
    pub(crate) fn query<A: Send + Sync + ?Sized + 'static, T: Send + 'static>(
        &self,
        asked: &Arc<A>,
        query: impl FnOnce(&A) -> io::Result<T> + Send + 'static,
    ) -> Answer<T> {
        let asked = Arc::clone(asked);
        let answer = self.ask(move || query(&asked))?;
        answer.map_err(|error| NoAnswer::from(&error))
    }
}

/// Asks in the order in which the decision looks at the answers, so that it names the query that
/// used up the time. The places are not facts about the disk, and stay unknown here.
pub(crate) fn collect<D: Disk + ?Sized>(
    disk: &Arc<D>,
    requested: u32,
    deadline: &Deadline,
) -> Facts {
    let number = deadline.query(disk, D::number);
    let description = deadline.query(disk, D::description);
    let geometry = deadline.query(disk, D::geometry);
    let size = deadline.query(disk, D::size);
    let sector_size = deadline.query(disk, D::sector_size);
    let layout = deadline.query(disk, D::layout);
    let backing_files = backing_files(disk, deadline);
    let ledger = deadline.query(disk, |disk| Ok(in_one_form(disk.ledger())));
    let described = description.as_ref().map_err(|why| *why);
    let layout = layout.as_ref().map_err(|why| *why);
    Facts {
        disk: DiskFacts {
            requested,
            number,
            bus_type: described.map(|it| BusType(it.bus_type)),
            sizes: [geometry.map(|it| it.size), size],
            sector_sizes: [geometry.map(|it| it.sector_size), sector_size],
            serial_number: described.map(|it| it.serial_number.clone()),
            model: described.map(|it| it.model.clone()),
            disk_guid: layout.map(|it| it.guid),
            partitions: layout.map(|it| it.partitions.clone()),
            backing_files,
        },
        // A ledger that cannot be read in time allows nothing.
        ledger: ledger.unwrap_or_default(),
        places: UNKNOWN_PLACES,
        // Only asked for a physical disk, which is refused before.
        marker: Err(NoAnswer::Missing),
        confirmed: None,
    }
}

/// Protects every disk until somebody finds them out.
const UNKNOWN_PLACES: Places = Places {
    windows: Err(NoAnswer::Missing),
    boot: Err(NoAnswer::Missing),
    page_files: Err(NoAnswer::Missing),
    repository: Err(NoAnswer::Missing),
    source: Err(NoAnswer::Missing),
};

/// Windows also names the parents of a differencing disk. They only show that it is one.
fn backing_files<D: Disk + ?Sized>(disk: &Arc<D>, deadline: &Deadline) -> Answer<Vec<BackingFile>> {
    let images = deadline.query(disk, D::backing_images)?;
    let ancestors = images.iter().map(|image| image.ancestors).max();
    let own = images
        .into_iter()
        .filter(|it| Some(it.ancestors) == ancestors);
    let fact = |image: BackingImage| {
        let path = image.path.clone();
        let (path, identity) = match deadline.query(disk, move |_| examine(&path)) {
            Ok(Entry { path, identity }) => (path, Ok(identity)),
            Err(why) => (image.path, Err(why)),
        };
        BackingFile {
            path,
            identity,
            has_parent: Ok(image.ancestors > 0),
        }
    };
    Ok(own.map(fact).collect())
}

fn examine(path: &Path) -> io::Result<Entry> {
    let path = one_form(path)?;
    let identity = FileIdentity::of(&path)?.ok_or(io::ErrorKind::NotFound)?;
    Ok(Entry { path, identity })
}

/// Leaves out what is not there any more, because no disk can have it.
fn in_one_form(entries: Vec<Entry>) -> Vec<Entry> {
    let convert = |Entry { path, identity }| {
        let path = one_form(&path).ok()?;
        Some(Entry { path, identity })
    };
    entries.into_iter().filter_map(convert).collect()
}

/// The same path for every way to name the folder. The ledger has a drive letter, but Windows
/// names the volume of a backing file by its GUID. The last part stays as it is, so that a link
/// is not taken for the file that it leads to.
fn one_form(path: &Path) -> io::Result<PathBuf> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    Ok(fs::canonicalize(folder)?.join(name))
}

#[cfg(test)]
mod tests;
