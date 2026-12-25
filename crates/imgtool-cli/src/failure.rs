//! Why a command failed, and the exit code that says so (image-backup BR-03).

use imgtool_engine::Error;
use imgtool_format::header::ObjectId;

use crate::text::with_causes;

/// Any failure that no other code describes.
pub(crate) const OTHER: u8 = 1;
/// Wrong usage or argument.
pub(crate) const USAGE: u8 = 2;
/// Damaged or missing repository data.
pub(crate) const DAMAGED: u8 = 3;
const LOCKED: u8 = 4;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Failure {
    #[error(transparent)]
    Engine(#[from] Error),
    #[error("writing the result failed")]
    Output(#[from] std::io::Error),
    #[error("backup {backup} was created, but reporting it failed")]
    Unreported {
        backup: ObjectId,
        source: std::io::Error,
    },
    #[error("the backup was restored, but reporting it failed")]
    RestoreUnreported { source: std::io::Error },
    #[error("no backup has an id that starts like this")]
    UnknownBackup,
    #[error("several backups have an id that starts like this: {}", listed(.matches))]
    AmbiguousBackup { matches: Vec<ObjectId> },
    #[error("backup {backup} is damaged and must be given by its whole id")]
    DamagedBackup { backup: ObjectId },
    #[error("deleting backups needs a confirmation: there is no terminal, so pass --yes")]
    NoTerminal,
    #[error("nothing was deleted, because it was not confirmed")]
    NotConfirmed,
    #[error("the backups were deleted, but reporting it failed")]
    ForgetUnreported { source: std::io::Error },
    #[error("{done}, but reporting it failed")]
    DoneUnreported {
        done: &'static str,
        source: std::io::Error,
    },
    /// The command has printed them.
    #[error("files that could not be deleted: {count}; everything else was done")]
    Undeleted { count: usize },
    /// `list` has printed them.
    #[error("backups that are damaged or cannot be read: {count}")]
    UnusableBackups { count: usize, code: u8 },
    /// The command has printed it.
    #[error("the repository has damaged objects: {count}")]
    Damage { count: usize, code: u8 },
}

/// On one line, because line breaks are escaped.
fn listed(ids: &[ObjectId]) -> String {
    let ids: Vec<_> = ids.iter().map(ObjectId::to_string).collect();
    ids.join(", ")
}

impl From<imgtool_repo::Error> for Failure {
    fn from(error: imgtool_repo::Error) -> Self {
        Self::Engine(error.into())
    }
}

impl Failure {
    /// Fails if `list` found unusable backups.
    pub(crate) fn unless_all_usable(causes: &[Error]) -> Result<(), Self> {
        match worst_code(causes) {
            None => Ok(()),
            Some(code) => Err(Self::UnusableBackups {
                count: causes.len(),
                code,
            }),
        }
    }

    /// Fails if there is damage.
    pub(crate) fn unless_intact(causes: &[Error]) -> Result<(), Self> {
        match worst_code(causes) {
            None => Ok(()),
            Some(code) => Err(Self::Damage {
                count: causes.len(),
                code,
            }),
        }
    }

    /// Fails if there is damage, or else if files could not be deleted.
    pub(crate) fn unless_done(causes: &[Error], undeleted: usize) -> Result<(), Self> {
        Self::unless_intact(causes)?;
        match undeleted {
            0 => Ok(()),
            count => Err(Self::Undeleted { count }),
        }
    }

    /// The whole message. `context` says what could not be done, so it is left out if it was done
    /// nevertheless.
    pub(crate) fn message(&self, context: &str) -> String {
        let causes = with_causes(self);
        match self {
            Self::Unreported { .. }
            | Self::RestoreUnreported { .. }
            | Self::ForgetUnreported { .. }
            | Self::DoneUnreported { .. }
            | Self::Undeleted { .. }
            | Self::Damage { .. }
            | Self::Engine(Error::Unverified { .. }) => causes,
            Self::Engine(Error::IncompleteTarget { source }) => {
                let causes = with_causes(source);
                format!("{context}: the target is incomplete and not usable: {causes}")
            }
            Self::Engine(Error::PartlyForgotten { forgotten, source }) => {
                let (gone, causes) = (listed(forgotten), with_causes(source));
                format!("{context}: already deleted: {gone}; then it failed: {causes}")
            }
            Self::Engine(_)
            | Self::Output(_)
            | Self::NoTerminal
            | Self::NotConfirmed
            | Self::UnknownBackup
            | Self::AmbiguousBackup { .. }
            | Self::DamagedBackup { .. }
            | Self::UnusableBackups { .. } => format!("{context}: {causes}"),
        }
    }

    pub(crate) const fn exit_code(&self) -> u8 {
        match self {
            Self::Engine(error) => code(error),
            Self::Output(_)
            | Self::Unreported { .. }
            | Self::RestoreUnreported { .. }
            | Self::ForgetUnreported { .. }
            | Self::DoneUnreported { .. }
            | Self::Undeleted { .. }
            | Self::NotConfirmed => OTHER,
            Self::UnknownBackup
            | Self::AmbiguousBackup { .. }
            | Self::DamagedBackup { .. }
            | Self::NoTerminal => USAGE,
            Self::UnusableBackups { code, .. } | Self::Damage { code, .. } => *code,
        }
    }
}

/// The exit code for several files that cannot be used; `None` without any. Damage outweighs a
/// file that may well be intact, because a newer version wrote it or it could not be read.
fn worst_code(causes: &[Error]) -> Option<u8> {
    let is_damaged = causes.iter().any(|cause| code(cause) == DAMAGED);
    match causes {
        [] => None,
        _ if is_damaged => Some(DAMAGED),
        _ => Some(OTHER),
    }
}

const fn code(error: &Error) -> u8 {
    match error {
        // Only `init` creates a repository, so a directory that is not empty was a wrong choice.
        Error::InvalidArgument { .. } | Error::NotEmpty => USAGE,
        Error::NotARepository
        | Error::Corrupt { .. }
        | Error::Foreign { .. }
        | Error::Missing { .. } => DAMAGED,
        Error::Locked => LOCKED,
        Error::Unverified { source, .. }
        | Error::IncompleteTarget { source }
        | Error::PartlyForgotten { source, .. }
        | Error::PruneStopped { source, .. } => code(source),
        Error::Unsupported { .. }
        | Error::InvalidTable { .. }
        | Error::Source { .. }
        | Error::Target { .. }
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

    use imgtool_engine::error::TargetOp;
    use imgtool_format::Feature;
    use imgtool_format::gpt::TableCopy;
    use imgtool_repo::error::{MissingObject, Remedy, StorageOp};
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

    fn foreign() -> Error {
        let object = ObjectName::Config;
        Error::Foreign { object }
    }

    fn unverified(cause: Error) -> Error {
        Error::Unverified {
            backup: ObjectId::from_bytes([0xab; 16]),
            source: Box::new(cause),
        }
    }

    fn incomplete(cause: Error) -> Error {
        Error::IncompleteTarget {
            source: Box::new(cause),
        }
    }

    fn partly_forgotten(cause: Error) -> Error {
        Error::PartlyForgotten {
            forgotten: vec![
                ObjectId::from_bytes([0xab; 16]),
                ObjectId::from_bytes([1; 16]),
            ],
            source: Box::new(cause),
        }
    }

    fn prune_stopped(backup: Option<ObjectId>, remedy: Remedy, cause: Error) -> Error {
        Error::PruneStopped {
            object: MissingObject::File(ObjectName::Manifest(ObjectId::from_bytes([1; 16]))),
            backup,
            remedy,
            source: Box::new(cause),
        }
    }

    fn target_full() -> Error {
        Error::Target {
            op: TargetOp::Write { offset: 0 },
            source: io::ErrorKind::StorageFull.into(),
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
            (target_full(), 1),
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
            (unverified(corrupt()), 3),
            (unverified(unreadable()), 1),
            (incomplete(corrupt()), 3),
            (incomplete(target_full()), 1),
            (partly_forgotten(unreadable()), 1),
            (prune_stopped(None, Remedy::RebuildIndex, corrupt()), 3),
            (prune_stopped(None, Remedy::UseNewerVersion, newer()), 1),
        ];
        for (error, expected) in cases {
            let name = format!("{error:?}");
            assert_eq!(Failure::from(error).exit_code(), expected, "{name}");
        }
        assert_eq!(Failure::from(io()).exit_code(), 1);
    }

    #[test]
    fn message_does_not_deny_a_backup_that_was_created() {
        let message = |error| Failure::from(error).message("cannot back up");
        assert_eq!(
            message(unverified(corrupt())),
            "backup abababababababababababababababab was created, but confirming it failed: \
             repo.cfg is damaged: "
        );
        assert_eq!(message(corrupt()), "cannot back up: repo.cfg is damaged: ");
    }

    #[test]
    fn message_does_not_deny_a_prune_that_was_not_reported() {
        let failure = Failure::DoneUnreported {
            done: "the repository was pruned",
            source: io::Error::other("closed"),
        };
        assert_eq!(
            failure.message("cannot prune"),
            "the repository was pruned, but reporting it failed: closed"
        );
        assert_eq!(failure.exit_code(), 1);
    }

    #[test]
    fn damage_outweighs_files_that_were_not_deleted() {
        Failure::unless_done(&[], 0).unwrap();
        let failure = Failure::unless_done(&[], 2).unwrap_err();
        assert_eq!(
            failure.message("cannot prune"),
            "files that could not be deleted: 2; everything else was done"
        );
        assert_eq!(failure.exit_code(), 1);
        let failure = Failure::unless_done(&[corrupt()], 2).unwrap_err();
        assert_eq!(failure.exit_code(), 3);
    }

    #[test]
    fn message_names_the_backups_that_are_already_deleted() {
        let failure = Failure::from(partly_forgotten(unreadable()));
        assert_eq!(
            failure.message("cannot forget"),
            "cannot forget: already deleted: abababababababababababababababab, \
             01010101010101010101010101010101; then it failed: \
             storage operation Read failed: permission denied"
        );
    }

    #[test]
    fn message_says_what_stopped_pruning_and_what_to_do() {
        let backup = Some(ObjectId::from_bytes([1; 16]));
        let stopped = prune_stopped(backup, Remedy::ForgetBackup, corrupt());
        assert_eq!(
            Failure::from(stopped).message("cannot prune"),
            "cannot prune: nothing was pruned, because \
             manifests/01010101010101010101010101010101.man, which backup \
             01010101010101010101010101010101 needs, cannot be used; forget that backup: \
             repo.cfg is damaged: "
        );
        let stopped = prune_stopped(None, Remedy::RestoreAccess, unreadable());
        assert_eq!(
            Failure::from(stopped).message("cannot prune"),
            "cannot prune: nothing was pruned, because \
             manifests/01010101010101010101010101010101.man cannot be used; \
             make sure that the file can be read: storage operation Read failed: permission denied"
        );
    }

    #[test]
    fn unusable_backups_exit_with_3_if_any_is_damaged() {
        let cases = [
            (vec![corrupt()], 3),
            (vec![newer(), corrupt(), unreadable()], 3),
            (vec![newer(), unreadable()], 1),
            (vec![foreign()], 3),
        ];
        for (causes, expected) in cases {
            let failure = Failure::unless_all_usable(&causes).unwrap_err();
            assert_eq!(failure.exit_code(), expected, "{causes:?}");
            let failure = Failure::unless_intact(&causes).unwrap_err();
            assert_eq!(failure.exit_code(), expected, "{causes:?}");
        }
        Failure::unless_all_usable(&[]).unwrap();
        Failure::unless_intact(&[]).unwrap();
    }
}
