//! The error type of all repository operations.

use std::io;

use skugga_format::blob::BlobId;
use skugga_format::header::ObjectId;
use skugga_format::{Feature, FormatError};

use crate::storage::ObjectName;

/// Why a repository operation failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid argument: {detail}")]
    InvalidArgument { detail: &'static str },
    /// A repository can only be created in an empty directory.
    #[error("the directory is not empty")]
    NotEmpty,
    #[error("the directory does not contain a repository")]
    NotARepository,
    #[error("the operation was cancelled")]
    Cancelled,
    /// An earlier call failed or was cancelled, so nothing more can be written.
    #[error("the session has already ended")]
    SessionEnded,
    /// Another process is using the repository.
    #[error("the repository is locked by another process")]
    Locked,
    #[error("not supported by this version: {what}")]
    Unsupported { what: Feature },
    #[error("{object} is damaged: {detail}")]
    Corrupt {
        object: ObjectName,
        detail: &'static str,
    },
    /// The file is intact, but its header names another repository, which may need it. It is never
    /// deleted.
    #[error("{object} belongs to another repository")]
    Foreign { object: ObjectName },
    #[error("missing: {object}")]
    Missing { object: MissingObject },
    #[error("the storage is full")]
    StorageFull,
    #[error("storage operation {op:?} failed")]
    Storage { op: StorageOp, source: io::Error },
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

/// For the error messages of this crate and of those that wrap it.
#[must_use]
pub fn needed_by(backup: &Option<ObjectId>) -> String {
    backup.map_or_else(String::new, |id| format!(", which backup {id} needs,"))
}

impl Error {
    /// Classifies a failed storage operation.
    pub(crate) fn storage(op: StorageOp, source: io::Error) -> Self {
        match source.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::StorageFull,
            _ => Self::Storage { op, source },
        }
    }

    /// Adds the name of the file that was parsed or built.
    pub(crate) fn format(object: ObjectName, error: FormatError) -> Self {
        match error {
            FormatError::InvalidArgument { detail } => Self::InvalidArgument { detail },
            FormatError::Unsupported { what } => Self::Unsupported { what },
            FormatError::Corrupt { detail } => Self::Corrupt { object, detail },
        }
    }
}

/// What an [`Error::Missing`] or an [`Error::PruneStopped`] refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MissingObject {
    /// A file that another file refers to.
    #[error("{0}")]
    File(ObjectName),
    /// A blob that no index lists.
    #[error("blob {0}")]
    Blob(BlobId),
}

/// What makes pruning possible again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Remedy {
    #[error("forget that backup")]
    ForgetBackup,
    /// A backup stores again what is in packs that are gone or too short.
    #[error("back up the source again if it still has the data, otherwise forget that backup")]
    BackUpAgain,
    #[error("rebuild the index, and forget the backup only if that does not help")]
    RebuildIndex,
    /// The object may be intact, so nothing should be forgotten.
    #[error("use a newer version of this program")]
    UseNewerVersion,
    /// The object may be intact, so nothing should be forgotten.
    #[error("make sure that the file can be read")]
    RestoreAccess,
    /// The object may be intact, so nothing should be forgotten.
    #[error("replace links in the repository by the files or directories that they lead to")]
    ReplaceLink,
    /// Another repository may need the object.
    #[error("move that file out of this repository")]
    MoveForeignFile,
}

/// The step at which the storage failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageOp {
    CreateDirectory,
    CreateTmp,
    Write,
    Flush,
    Publish,
    OpenRead,
    Read,
    List,
    Len,
    Modified,
    Remove,
    Lock,
    ConfirmLock,
}

/// A run that could not finish, with what it had found and done by then.
#[derive(Debug)]
pub struct Interrupted<R> {
    pub error: Error,
    /// `None` if there was nothing to tell.
    pub report: Option<Box<R>>,
}

impl<R> From<Error> for Interrupted<R> {
    fn from(error: Error) -> Self {
        Self {
            error,
            report: None,
        }
    }
}
