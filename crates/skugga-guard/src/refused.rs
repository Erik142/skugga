use crate::facts::NoAnswer;

/// The disk was not written. Nothing else about it was changed either, unless the refusal came
/// after an authorised disk was taken offline.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("disk {disk} may not be written: {reason}")]
pub struct GuardRefused {
    /// The number that the caller asked for.
    pub disk: u32,
    pub reason: Reason,
}

/// The first condition that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Reason {
    #[error("{query} is not known: {why}")]
    Unanswered { query: Query, why: NoAnswer },
    #[error("the answers about {query} disagree")]
    Disagreement { query: Query },
    #[error("it is not a virtual disk with a backing file, and this program writes to no other")]
    PhysicalDisk,
    #[error("it has {count} backing files instead of one")]
    BackingFiles { count: usize },
    #[error("its backing file is a differencing disk")]
    DifferencingDisk,
    #[error("its backing file is not in the ledger of the test disks")]
    NotInLedger,
    #[error("it is a part of a storage pool or of a dynamic disk")]
    PoolMember,
    #[error("it holds {0}")]
    Protected(Place),
    #[error("the disk with {place} is not known: {why}")]
    PlaceUnknown { place: Place, why: NoAnswer },
    #[error("this computer is marked as one whose physical disks are never written")]
    Marker,
    #[error("it was not confirmed by its serial number, or by size and model if it has none")]
    NotConfirmed,
    #[error("it is not the disk that was examined or confirmed before")]
    IdentityChanged,
}

/// What the system was asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Query {
    #[error("the disk number")]
    DiskNumber,
    #[error("the bus type")]
    BusType,
    #[error("the size")]
    Size,
    #[error("the sector size")]
    SectorSize,
    #[error("the serial number")]
    SerialNumber,
    #[error("the model")]
    Model,
    #[error("the disk GUID")]
    DiskGuid,
    #[error("the partition table")]
    Partitions,
    #[error("the backing file")]
    BackingFile,
    #[error("the identity of the backing file")]
    BackingFileIdentity,
    #[error("the parent of the backing file")]
    Parent,
    #[error("the marker against writing to physical disks")]
    Marker,
    #[error("whether it is online")]
    Online,
    #[error("whether another restore uses it")]
    InUse,
}

/// Something whose disk is never written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Place {
    #[error("the running Windows")]
    Windows,
    #[error("the boot or EFI partition")]
    Boot,
    #[error("a page file")]
    PageFile,
    #[error("the repository")]
    Repository,
    #[error("the source")]
    Source,
}
