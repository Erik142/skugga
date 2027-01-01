//! The error type of all engine operations.

use std::borrow::Cow;
use std::io;

use skugga_format::Feature;
use skugga_format::gpt::{GptError, TableCopy};
use skugga_format::header::ObjectId;
use skugga_repo::error::{MissingObject, Remedy, StorageOp, needed_by};
use skugga_repo::storage::ObjectName;

use crate::disk::{HResult, SnapshotStage};

/// Why an engine operation failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid argument: {detail}")]
    InvalidArgument { detail: Cow<'static, str> },
    /// The source may be intact, but this version cannot back it up.
    #[error("not supported by this version: {what}")]
    Unsupported { what: &'static str },
    /// The same because of one partition, given by its number in the partition table.
    #[error("partition {partition} is not supported by this version: {what}")]
    UnsupportedPartition { partition: u32, what: &'static str },
    /// The source has a damaged partition table. It is not repaired from the other copy.
    #[error("the {table} partition table is invalid: {detail}")]
    InvalidTable {
        table: TableCopy,
        detail: &'static str,
    },
    /// `offset` is where the failed read started, in bytes from the start of the source.
    #[error("reading the source at offset {offset} failed")]
    Source { offset: u64, source: io::Error },
    /// No backup was created. `code` is what the system answered.
    #[error("the snapshot failed at stage {stage} (code {code})")]
    Snapshot { stage: SnapshotStage, code: HResult },
    #[error("{op} failed")]
    Target { op: TargetOp, source: io::Error },
    /// This disk must not be written, and nothing was.
    #[error("disk {disk} may not be written: {reason}")]
    GuardRefused { disk: u32, reason: String },
    /// A restore stopped before it wrote to a disk, whose content is as it was. But the disk was
    /// online before.
    #[error("nothing was written, but the disk could not be brought online again")]
    LeftOffline { source: Box<Self> },
    /// A restore stopped after it began to change the target, which is not usable now. After any
    /// other error of a restore except [`Self::LeftOffline`], the target is as it was.
    #[error("the target is incomplete")]
    IncompleteTarget { source: Box<Self> },
    /// `partition` is its number in the partition table.
    #[error("partition {partition} is encrypted with BitLocker")]
    EncryptedVolume { partition: u32 },
    #[error("the operation was cancelled")]
    Cancelled,

    // The repository. These have the meaning they have in `skugga_repo::Error`.
    /// A repository can only be created in an empty directory.
    #[error("the directory is not empty")]
    NotEmpty,
    #[error("the directory does not contain a repository")]
    NotARepository,
    /// Another process is using the repository.
    #[error("the repository is locked by another process")]
    Locked,
    /// The repository needs a newer version.
    #[error("not supported by this version: {what}")]
    UnsupportedFormat { what: Feature },
    #[error("{object} is damaged: {detail}")]
    Corrupt {
        object: ObjectName,
        detail: &'static str,
    },
    /// Another repository may need the file, so it is never deleted.
    #[error("{object} belongs to another repository")]
    Foreign { object: ObjectName },
    #[error("missing: {object}")]
    Missing { object: MissingObject },
    #[error("the storage is full")]
    StorageFull,
    #[error("storage operation {op:?} failed")]
    Storage { op: StorageOp, source: io::Error },
    /// An earlier write failed or was cancelled, so nothing more can be written.
    #[error("the session has already ended")]
    SessionEnded,
    /// The operating system could not supply random bytes for an identifier.
    #[error("no random data available")]
    RandomSource { source: io::Error },
    /// The backup exists and is listed, but flushing it or reading it back failed. It may be
    /// damaged, or be lost if the power fails.
    #[error("backup {backup} was created, but confirming it failed")]
    Unverified { backup: ObjectId, source: Box<Self> },
    /// Forgetting backups failed after the manifests of these were deleted. If the power fails,
    /// they may appear again.
    #[error("the operation failed after {} backups were deleted", .forgotten.len())]
    PartlyForgotten {
        forgotten: Vec<ObjectId>,
        source: Box<Self>,
    },
    /// Pruning stopped before it changed anything, because this object cannot be used. Without
    /// it, it is not known what the backups need.
    #[error("nothing was pruned, because {object}{} cannot be used; {remedy}", needed_by(.backup))]
    PruneStopped {
        object: MissingObject,
        /// The backup that needs the object, if that is known.
        backup: Option<ObjectId>,
        remedy: Remedy,
        source: Box<Self>,
    },
}

/// The step at which a target failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TargetOp {
    #[error("examining the target")]
    Examine,
    #[error("opening the target")]
    Open,
    #[error("locking the target")]
    Lock,
    #[error("creating the target")]
    Create,
    #[error("discarding the old content of the target")]
    Discard,
    #[error("setting the length of the target")]
    SetLen,
    /// `offset` is where the write started, in bytes from the start of the target.
    #[error("writing the target at offset {offset}")]
    Write { offset: u64 },
    #[error("flushing the target")]
    Flush,
    #[error("taking the target offline")]
    TakeOffline,
    /// Overwriting both ends of a disk with zeros. `offset` is where the write started.
    #[error("erasing the target at offset {offset}")]
    Erase { offset: u64 },
    /// Comparing what was written. `offset` is where the read started.
    #[error("reading the target back at offset {offset}")]
    ReadBack { offset: u64 },
}

impl Error {
    /// For `map_err`.
    pub(crate) const fn target(op: TargetOp) -> impl FnOnce(io::Error) -> Self {
        move |source| Self::Target { op, source }
    }

    /// For `map_err`, once the target of a restore was changed.
    pub(crate) fn incomplete(self) -> Self {
        let source = Box::new(self);
        Self::IncompleteTarget { source }
    }
}

impl From<GptError> for Error {
    fn from(error: GptError) -> Self {
        match error {
            GptError::Unsupported { what } => Self::Unsupported { what },
            GptError::Invalid { table, detail } => Self::InvalidTable { table, detail },
        }
    }
}

impl From<skugga_repo::Error> for Error {
    fn from(error: skugga_repo::Error) -> Self {
        use skugga_repo::Error as Repo;
        match error {
            Repo::InvalidArgument { detail } => Self::InvalidArgument {
                detail: detail.into(),
            },
            Repo::NotEmpty => Self::NotEmpty,
            Repo::NotARepository => Self::NotARepository,
            Repo::Cancelled => Self::Cancelled,
            Repo::SessionEnded => Self::SessionEnded,
            Repo::Locked => Self::Locked,
            Repo::Unsupported { what } => Self::UnsupportedFormat { what },
            Repo::Corrupt { object, detail } => Self::Corrupt { object, detail },
            Repo::Foreign { object } => Self::Foreign { object },
            Repo::Missing { object } => Self::Missing { object },
            Repo::StorageFull => Self::StorageFull,
            Repo::Storage { op, source } => Self::Storage { op, source },
            Repo::RandomSource { source } => Self::RandomSource { source },
            Repo::Unverified { backup, source } => Self::Unverified {
                backup,
                source: Box::new((*source).into()),
            },
            Repo::PartlyForgotten { forgotten, source } => Self::PartlyForgotten {
                forgotten,
                source: Box::new((*source).into()),
            },
            Repo::PruneStopped {
                object,
                backup,
                remedy,
                source,
            } => Self::PruneStopped {
                object,
                backup,
                remedy,
                source: Box::new((*source).into()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_step_is_named_with_its_offset() {
        let cases = [
            (TargetOp::Examine, "examining the target failed"),
            (TargetOp::Open, "opening the target failed"),
            (TargetOp::Lock, "locking the target failed"),
            (TargetOp::Create, "creating the target failed"),
            (
                TargetOp::Discard,
                "discarding the old content of the target failed",
            ),
            (TargetOp::SetLen, "setting the length of the target failed"),
            (
                TargetOp::Write { offset: 7 },
                "writing the target at offset 7 failed",
            ),
            (TargetOp::Flush, "flushing the target failed"),
            (TargetOp::TakeOffline, "taking the target offline failed"),
            (
                TargetOp::Erase { offset: 7 },
                "erasing the target at offset 7 failed",
            ),
            (
                TargetOp::ReadBack { offset: 7 },
                "reading the target back at offset 7 failed",
            ),
        ];
        for (op, expected) in cases {
            let error = Error::target(op)(io::ErrorKind::PermissionDenied.into());
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn failed_snapshot_names_its_stage_and_code() {
        for (stage, code, expected) in [
            (
                SnapshotStage::Privileges,
                0x8007_0005,
                "the snapshot failed at stage privileges, which needs administrator rights \
                 (code 0x80070005)",
            ),
            (
                SnapshotStage::Create,
                0x316,
                "the snapshot failed at stage create (code 0x00000316)",
            ),
        ] {
            let code = HResult(code);
            assert_eq!(Error::Snapshot { stage, code }.to_string(), expected);
        }
    }
}
