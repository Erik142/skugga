//! Backing up a disk of a running system through snapshots of its volumes
//! (`docs/architecture.md` sections 4 and 10).
//!
//! What asks the operating system is behind [`SourceDisk`] and [`SnapshotProvider`], which the
//! caller passes in. The order of the steps of a snapshot is decided here.

mod aligned;
mod backup;
mod bitmap;
mod listing;
mod plan;
mod snapshot;
mod source;
mod worker;

use std::fmt;
use std::io;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use skugga_format::manifest::Guid;

use crate::Error;

pub use backup::{DiskBackup, DiskBackupOptions};
pub use listing::{DiskPartition, partitions};

/// A disk of the running system. It is only read.
pub trait SourceDisk: Sync {
    /// Asks anew each time. An error is returned to the caller of the backup as it is.
    fn describe(&self) -> Result<DiskDescription, Error>;

    /// Fills `buf` from `offset`, a position on the disk. It fails if the disk ends before.
    ///
    /// Several threads may call this at once, for any ranges of whole sectors: `offset`, the
    /// length and the address of `buf` are multiples of
    /// [`DiskDescription::logical_sector_size`].
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;

    /// Fails if the repository in this directory lies on one of `volumes`, which are to be
    /// stored. It is called before the snapshot, and before anything in the repository changes.
    fn expect_outside(&self, volumes: &[Volume], repository: &Path) -> Result<(), Error>;
}

/// What the system says about a disk. The partitions come from the partition table instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskDescription {
    /// In bytes.
    pub size: u64,
    pub logical_sector_size: u32,
    /// As the disk states it. An impossible one is not recorded.
    pub physical_sector_size: u32,
    /// At most 1 KiB.
    pub model: String,
    /// Of the computer that the disk is in. At most 1 KiB.
    pub computer_name: String,
    /// An offline disk is refused.
    pub is_online: bool,
    pub volumes: Vec<Volume>,
}

/// A volume that lies in one piece on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Names it for the [`SnapshotProvider`], and for nothing else.
    pub name: String,
    /// In bytes from the start of the disk.
    pub offset: u64,
    /// In bytes.
    pub len: u64,
    /// Whether Windows says that it holds NTFS. Ignored if it is locked or converting.
    pub is_ntfs: bool,
    pub bitlocker: BitLocker,
}

/// The state of BitLocker on a volume.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BitLocker {
    /// Not protected.
    #[default]
    Off,
    /// Protected and readable, also while the protection is suspended.
    Unlocked,
    Locked,
    /// Being encrypted or decrypted.
    Converting,
}

/// Where a backup gets its snapshots from.
pub trait SnapshotProvider {
    /// A session for one set of snapshots. This must not block or fail: it asks the system
    /// nothing, which is left to [`SnapshotSession::initialize`].
    fn session(&self) -> Box<dyn SnapshotSession>;
}

/// The steps of one set of snapshots, called in the order in which they are listed. After one
/// that fails, no other follows, except that [`Self::start_set`] is tried again.
///
/// Dropping the session releases everything that it created, whatever steps were done. All
/// devices from [`Self::open`] are dropped before.
///
/// All steps and the drop happen in one thread, which has no other use. A step may block, but the
/// backup has failed if it takes longer than 120 s. The thread is then left to itself, and drops
/// the session when the step returns.
pub trait SnapshotSession: Send {
    fn initialize(&mut self) -> Result<(), HResult>;

    fn gather_metadata(&mut self) -> Result<(), HResult>;

    /// Starts the one set of the session. If this fails with [`HResult::SNAPSHOT_IN_PROGRESS`],
    /// it is called again later.
    fn start_set(&mut self) -> Result<(), HResult>;

    /// All volumes get their snapshots at the same moment.
    fn add_volumes(&mut self, volumes: &[Volume]) -> Result<(), HResult>;

    fn prepare(&mut self) -> Result<(), HResult>;

    /// Asks all writers how they are, and returns those that failed. Called after
    /// [`Self::prepare`], and again after [`Self::create`].
    fn failed_writers(&mut self) -> Result<Vec<FailedWriter>, HResult>;

    /// Creates the snapshots.
    fn create(&mut self) -> Result<(), HResult>;

    /// Opens the snapshot of a volume that was added, for reading only. Called once for each.
    fn open(&mut self, volume: &Volume) -> Result<Box<dyn SnapshotDevice>, HResult>;

    /// Asks whether the snapshot of a volume that was opened is still there. Windows can remove
    /// it by itself. Called once for each, after everything was read.
    ///
    /// The answer for one that is gone is [`HResult::SNAPSHOT_NOT_FOUND`].
    fn expect_present(&mut self, volume: &Volume) -> Result<(), HResult>;

    /// Says that the backup has read everything. Until this succeeded there is no backup.
    fn complete(&mut self) -> Result<(), HResult>;
}

/// An application that did not bring its files into a consistent state for the snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedWriter {
    pub class_id: Guid,
    /// Untrusted text, which can contain control characters.
    pub name: String,
    /// If it is 0, another one is reported.
    pub code: HResult,
}

/// The snapshot of one volume.
pub trait SnapshotDevice: Send + Sync {
    /// In bytes. A snapshot of another length than its partition is refused.
    fn size(&self) -> u64;

    /// Like [`SourceDisk::read_at`], with the same alignment, but `offset` is a position in the
    /// volume.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()>;

    /// What Windows says about the NTFS volume in the snapshot, not about the running one.
    fn volume_state(&self) -> io::Result<VolumeState>;

    /// Asks Windows which clusters of the volume in the snapshot are used, from `first_cluster`
    /// on. That is inside the volume and a multiple of 32768. `max_len` is in bytes.
    ///
    /// The answer has exactly the bytes up to the last cluster, or `max_len` if those are more.
    /// That Windows has more data than fits is no error. Where the answer starts and how many
    /// clusters are left is passed on as Windows says it: the caller refuses what does not fit.
    fn bitmap(&self, first_cluster: u64, max_len: usize) -> io::Result<BitmapPiece>;
}

/// What Windows says about an NTFS volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeState {
    /// In bytes.
    pub cluster_size: u32,
    /// Of the whole volume.
    pub cluster_count: u64,
    /// Whether the volume is marked for a check, so that its allocation data may be wrong.
    pub is_dirty: bool,
}

/// A part of the volume bitmap, as Windows returned it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitmapPiece {
    /// The cluster of the first bit. Windows may start before the one it was asked for.
    pub first_cluster: u64,
    /// How many clusters the volume has from `first_cluster` on, also if `bits` has fewer.
    pub clusters_left: u64,
    /// One bit for each cluster, least significant bit first. A set bit means used. Bits after
    /// the last cluster have no meaning.
    pub bits: Vec<u8>,
}

/// The time that limits the steps of a snapshot.
pub trait Clock {
    fn now(&self) -> Instant;

    fn sleep(&self, duration: Duration);
}

/// The real time. Only tests use another one.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, duration: Duration) {
        thread::sleep(duration);
    }
}

/// The step at which a snapshot failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotStage {
    /// Not a step of a session: whoever opens the disk finds this out before.
    #[error("privileges, which needs administrator rights")]
    Privileges,
    #[error("initialize")]
    Initialize,
    #[error("gather metadata")]
    GatherMetadata,
    #[error("start set")]
    StartSet,
    #[error("add volumes")]
    AddVolumes,
    #[error("prepare")]
    Prepare,
    #[error("writer status")]
    WriterStatus,
    #[error("create")]
    Create,
    #[error("open")]
    Open,
    #[error("look for the snapshot")]
    StillExists,
    #[error("complete")]
    Complete,
}

/// A code of Windows that says why something failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HResult(pub u32);

impl HResult {
    /// A step took longer than it may.
    pub const TIMED_OUT: Self = Self(0x8007_05B4);
    /// Another snapshot is being created.
    pub const SNAPSHOT_IN_PROGRESS: Self = Self(0x8004_2316);
    /// There is no such snapshot.
    pub const SNAPSHOT_NOT_FOUND: Self = Self(0x8004_2308);
    /// A step ended without an answer, or a writer failed without saying why.
    const UNEXPECTED: Self = Self(0x8000_FFFF);
}

impl fmt::Display for HResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#010x}", self.0)
    }
}
