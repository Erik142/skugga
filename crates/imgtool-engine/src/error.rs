//! The error type of all engine operations.

use std::io;

use imgtool_format::Feature;
use imgtool_format::gpt::{GptError, TableCopy};
use imgtool_format::header::ObjectId;
use imgtool_repo::error::{MissingObject, StorageOp};
use imgtool_repo::storage::ObjectName;

/// Why an engine operation failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid argument: {detail}")]
    InvalidArgument { detail: &'static str },
    /// The source may be intact, but this version cannot back it up.
    #[error("not supported by this version: {what}")]
    Unsupported { what: &'static str },
    /// The source has a damaged partition table. It is not repaired from the other copy.
    #[error("the {table} partition table is invalid: {detail}")]
    InvalidTable {
        table: TableCopy,
        detail: &'static str,
    },
    /// `offset` is where the failed read started, in bytes from the start of the source.
    #[error("reading the source at offset {offset} failed")]
    Source { offset: u64, source: io::Error },
    /// `offset` is where the failed write started, in bytes from the start of the target, or 0 if
    /// something else than a write failed.
    #[error("writing the target at offset {offset} failed")]
    Target { offset: u64, source: io::Error },
    /// A restore stopped after it began to change the target, which is not usable now. After any
    /// other error of a restore, the target is as it was.
    #[error("the target is incomplete")]
    IncompleteTarget { source: Box<Self> },
    /// `partition` is its number in the partition table.
    #[error("partition {partition} is encrypted with BitLocker")]
    EncryptedVolume { partition: u32 },
    #[error("the operation was cancelled")]
    Cancelled,

    // The repository. These have the meaning they have in `imgtool_repo::Error`.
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
}

impl From<GptError> for Error {
    fn from(error: GptError) -> Self {
        match error {
            GptError::Unsupported { what } => Self::Unsupported { what },
            GptError::Invalid { table, detail } => Self::InvalidTable { table, detail },
        }
    }
}

impl From<imgtool_repo::Error> for Error {
    fn from(error: imgtool_repo::Error) -> Self {
        use imgtool_repo::Error as Repo;
        match error {
            Repo::InvalidArgument { detail } => Self::InvalidArgument { detail },
            Repo::NotEmpty => Self::NotEmpty,
            Repo::NotARepository => Self::NotARepository,
            Repo::Cancelled => Self::Cancelled,
            Repo::SessionEnded => Self::SessionEnded,
            Repo::Locked => Self::Locked,
            Repo::Unsupported { what } => Self::UnsupportedFormat { what },
            Repo::Corrupt { object, detail } => Self::Corrupt { object, detail },
            Repo::Missing { object } => Self::Missing { object },
            Repo::StorageFull => Self::StorageFull,
            Repo::Storage { op, source } => Self::Storage { op, source },
            Repo::RandomSource { source } => Self::RandomSource { source },
            Repo::Unverified { backup, source } => Self::Unverified {
                backup,
                source: Box::new((*source).into()),
            },
        }
    }
}
