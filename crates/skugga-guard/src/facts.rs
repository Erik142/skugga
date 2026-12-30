//! What the decision is made from. Whoever collects it passes on what the system answered, and
//! never replaces a missing answer by a guess.

use std::path::PathBuf;

use crate::ledger::{Entry, FileIdentity};

/// What the system said to one query.
pub type Answer<T> = Result<T, NoAnswer>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NoAnswer {
    /// The query failed or took too long.
    #[error("the query failed")]
    Failed,
    /// The query succeeded, but its answer does not contain the value.
    #[error("the system did not say")]
    Missing,
}

#[derive(Debug, Clone)]
pub struct Facts {
    pub disk: DiskFacts,
    /// Empty if the ledger is missing, damaged or cannot be trusted.
    pub ledger: Vec<Entry>,
    pub places: Places,
    /// Whether this computer has the file that forbids writing to physical disks.
    pub marker: Answer<bool>,
    /// What the user confirmed. Only a physical disk needs it.
    pub confirmed: Option<Confirmed>,
}

/// The answers about one disk, all from the same open handle. `None` and an empty list are
/// answers too: the disk has no such thing.
#[derive(Debug, Clone)]
pub struct DiskFacts {
    /// The number that the caller asked for.
    pub requested: u32,
    /// The number that the open handle reports.
    pub number: Answer<u32>,
    pub bus_type: Answer<BusType>,
    /// In bytes, from two different queries.
    pub sizes: [Answer<u64>; 2],
    /// In bytes, from two different queries.
    pub sector_sizes: [Answer<u32>; 2],
    pub serial_number: Answer<Option<String>>,
    pub model: Answer<Option<String>>,
    pub disk_guid: Answer<Option<[u8; 16]>>,
    pub backing_files: Answer<Vec<BackingFile>>,
}

/// A `STORAGE_BUS_TYPE` of Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusType(pub i32);

impl BusType {
    /// Windows does not know the bus.
    pub const UNKNOWN: Self = Self(0);
    pub const FILE_BACKED_VIRTUAL: Self = Self(15);
}

/// A file that Windows names as the content of a virtual disk.
#[derive(Debug, Clone)]
pub struct BackingFile {
    pub path: PathBuf,
    pub identity: Answer<FileIdentity>,
    /// Whether the file holds only the differences to another one.
    pub has_parent: Answer<bool>,
}

/// The numbers of the disks that each protected thing lies on. An empty list says that it is
/// known to be on no disk of this computer, never that the search found nothing.
#[derive(Debug, Clone)]
pub struct Places {
    pub windows: Answer<Vec<u32>>,
    /// The boot or EFI partition of the running Windows.
    pub boot: Answer<Vec<u32>>,
    pub page_files: Answer<Vec<u32>>,
    pub repository: Answer<Vec<u32>>,
    /// The disks that the same operation reads. A restore has none.
    pub source: Answer<Vec<u32>>,
}

/// What tells a disk from every other one, and shows that it was replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub bus_type: BusType,
    pub size: u64,
    pub sector_size: u32,
    pub serial_number: Option<String>,
    pub disk_guid: Option<[u8; 16]>,
    pub backing_files: Vec<Entry>,
}

#[derive(Debug, Clone)]
pub struct Confirmed {
    pub typed: Typed,
    /// The disk as it was when the user confirmed it.
    pub identity: Identity,
}

/// What the user typed to confirm a physical disk.
#[derive(Debug, Clone)]
pub enum Typed {
    SerialNumber(String),
    /// Counts only for a disk without a serial number.
    SizeAndModel {
        size: u64,
        model: String,
    },
}
