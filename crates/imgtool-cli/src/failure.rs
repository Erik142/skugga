//! Why a command failed, and the exit code that says so (image-backup BR-03).

use imgtool_engine::Error;

/// Any failure that no other code describes.
pub(crate) const OTHER: u8 = 1;
/// Wrong usage or argument.
pub(crate) const USAGE: u8 = 2;
/// Damaged or missing repository data.
const DAMAGED: u8 = 3;
const LOCKED: u8 = 4;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Failure {
    #[error(transparent)]
    Engine(#[from] Error),
    #[error("writing the result failed")]
    Output(#[from] std::io::Error),
    /// `list` has printed them.
    #[error("backups that are damaged or cannot be read: {count}")]
    UnusableBackups { count: usize, code: u8 },
}

impl From<imgtool_repo::Error> for Failure {
    fn from(error: imgtool_repo::Error) -> Self {
        Self::Engine(error.into())
    }
}

impl Failure {
    /// Fails if `list` found unusable backups. Damage outweighs a manifest that may well be
    /// intact, because a newer version wrote it or it could not be read.
    pub(crate) fn unless_all_usable(causes: &[Error]) -> Result<(), Self> {
        if causes.is_empty() {
            return Ok(());
        }
        let damaged = causes.iter().any(|cause| code(cause) == DAMAGED);
        Err(Self::UnusableBackups {
            count: causes.len(),
            code: if damaged { DAMAGED } else { OTHER },
        })
    }

    pub(crate) const fn exit_code(&self) -> u8 {
        match self {
            Self::Engine(error) => code(error),
            Self::Output(_) => OTHER,
            Self::UnusableBackups { code, .. } => *code,
        }
    }
}

const fn code(error: &Error) -> u8 {
    match error {
        // Only `init` creates a repository, so a directory that is not empty was a wrong choice.
        Error::InvalidArgument { .. } | Error::NotEmpty => USAGE,
        Error::NotARepository | Error::Corrupt { .. } | Error::Missing { .. } => DAMAGED,
        Error::Locked => LOCKED,
        Error::Unsupported { .. }
        | Error::InvalidTable { .. }
        | Error::Source { .. }
        | Error::EncryptedVolume { .. }
        | Error::Cancelled
        | Error::UnsupportedFormat { .. }
        | Error::StorageFull
        | Error::Storage { .. }
        | Error::SessionEnded
        | Error::RandomSource { .. } => OTHER,
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use imgtool_format::Feature;
    use imgtool_format::gpt::TableCopy;
    use imgtool_repo::error::{MissingObject, StorageOp};
    use imgtool_repo::storage::ObjectName;

    use super::*;

    fn newer() -> Error {
        Error::UnsupportedFormat {
            what: Feature::MajorVersion(2),
        }
    }

    fn corrupt() -> Error {
        Error::Corrupt {
            object: ObjectName::Config,
            detail: "",
        }
    }

    fn unreadable() -> Error {
        Error::Storage {
            op: StorageOp::Read,
            source: io::ErrorKind::PermissionDenied.into(),
        }
    }

    #[test]
    fn every_error_has_its_exit_code() {
        let io = || io::Error::other("");
        let missing = MissingObject::File(ObjectName::Config);
        let table = TableCopy::Primary;
        let cases = [
            (Error::InvalidArgument { detail: "" }, 2),
            (Error::Unsupported { what: "" }, 1),
            (Error::InvalidTable { table, detail: "" }, 1),
            (
                Error::Source {
                    offset: 0,
                    source: io(),
                },
                1,
            ),
            (Error::EncryptedVolume { partition: 1 }, 1),
            (Error::Cancelled, 1),
            (Error::NotEmpty, 2),
            (Error::NotARepository, 3),
            (Error::Locked, 4),
            (newer(), 1),
            (corrupt(), 3),
            (Error::Missing { object: missing }, 3),
            (Error::StorageFull, 1),
            (unreadable(), 1),
            (Error::SessionEnded, 1),
            (Error::RandomSource { source: io() }, 1),
        ];
        for (error, expected) in cases {
            let name = format!("{error:?}");
            assert_eq!(Failure::from(error).exit_code(), expected, "{name}");
        }
        assert_eq!(Failure::from(io()).exit_code(), 1);
    }

    #[test]
    fn unusable_backups_exit_with_3_if_any_is_damaged() {
        let cases = [
            (vec![corrupt()], 3),
            (vec![newer(), corrupt(), unreadable()], 3),
            (vec![newer(), unreadable()], 1),
        ];
        for (causes, expected) in cases {
            let failure = Failure::unless_all_usable(&causes).unwrap_err();
            assert_eq!(failure.exit_code(), expected, "{causes:?}");
        }
        Failure::unless_all_usable(&[]).unwrap();
    }
}
