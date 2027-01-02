//! The results of a backup and of a restore.

use std::time::Duration;

use skugga_format::header::ObjectId;
use skugga_repo::storage::ObjectName;

use crate::disk::HResult;

/// What a finished backup consists of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub backup_id: ObjectId,
    /// Bytes of the used units in all stored partitions.
    pub used_bytes: u64,
    /// Data blobs that this backup added.
    pub new_chunks: u64,
    /// References to data blobs that were stored before this backup. They were not read again,
    /// except after [`Warning::UnusableTombstone`].
    pub reused_chunks: u64,
    /// Total size of the new blobs, including region maps, uncompressed.
    pub new_raw_bytes: u64,
    /// The same as stored.
    pub new_stored_bytes: u64,
    /// Until just before the commit, in whole milliseconds, as recorded in the manifest.
    pub duration: Duration,
    /// From the request of the snapshot until it was there, with all waiting and with an attempt
    /// that was given up. `None` if the source is no disk.
    pub snapshot_time: Option<Duration>,
    /// Bytes outside all partitions and partition tables, which are not stored.
    pub bytes_outside_partitions: u64,
    pub warnings: Vec<Warning>,
}

/// Something about a successful backup that the user should know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// Free space of an NTFS partition was stored too, because its allocation data cannot be
    /// trusted.
    AllSectorsStored {
        partition: u32,
        reason: &'static str,
    },
    /// A partition with the type of a Microsoft reserved partition was not stored, although it is
    /// larger than one or holds a file system.
    ReservedSkipped { partition: u32, len: u64 },
    /// The user excluded this partition, so it is recorded without its content.
    PartitionExcluded { partition: u32 },
    /// The partition is protected by BitLocker, and its content is stored decrypted.
    StoredDecrypted { partition: u32 },
    /// An application failed to prepare its files for the snapshot, also when a second one was
    /// taken. They may be stored as a power cut would leave them.
    WriterFailed {
        /// Untrusted text, which can contain control characters.
        name: String,
        code: HResult,
    },
    /// An index file of the repository cannot be used. What only it lists was stored again.
    DamagedIndex { file: ObjectName },
    /// A tombstone of the repository is damaged or cannot be read. It may list packs with damaged
    /// blobs, so everything that was reused was read first.
    UnusableTombstone { file: ObjectName },
    /// The storage of the repository does not offer to flush directories, so a power cut soon
    /// after the backup can make it disappear.
    NamesNotDurable,
}

/// What a finished restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// Bytes of the data chunks and of both partition tables. On a disk also those of the chunks
    /// of zeros, which an image file reads as zeros without having been written, and of the zeros
    /// at the ends of the partitions without content.
    pub written_bytes: u64,
    /// Partitions whose content the backup does not hold. In an image file they read as zeros. On
    /// a disk only their first and last MiB are zeros, and what lies between keeps old content,
    /// like all other space that the backup does not hold.
    pub unstored: Vec<UnstoredPartition>,
    /// Partitions of which parts could not be read when the backup was made. Those are zeros.
    pub unreadable: Vec<UnreadablePartition>,
    /// Whether all that was written to a disk was read from it again and compared, before the
    /// partition tables were written.
    pub read_back: bool,
    /// Whether the backup records a volume that BitLocker protects. Its content is restored
    /// unencrypted.
    pub bitlocker: bool,
    pub duration: Duration,
}

/// A partition that a backup records without its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnstoredPartition {
    /// Its number in the partition table.
    pub number: u32,
    /// Untrusted text, which can contain control characters.
    pub name: String,
}

/// A partition of which a backup lacks parts, because the source could not be read there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadablePartition {
    /// Its number in the partition table.
    pub number: u32,
    /// Untrusted text, which can contain control characters.
    pub name: String,
    /// Size of these parts together.
    pub bytes: u64,
}
