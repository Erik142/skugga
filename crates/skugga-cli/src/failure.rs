//! Why a command failed, and the exit code that says so (image-backup BR-03).

use std::io::{self, Write};

use skugga_engine::Error;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::error::Interrupted;

use crate::text::{escape, with_causes};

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
    #[error("the directory manifests/ is missing although there are packs: backups may be lost")]
    ManifestsMissing,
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
    #[error("the repository has {}: {count}", kind_of(*.code))]
    Damage { count: usize, code: u8 },
}

/// The report of a run, and why it could not finish. Fails if there is nothing to print.
pub(crate) fn reported<R>(
    outcome: Result<R, Interrupted<R>>,
) -> Result<(R, Option<skugga_repo::Error>), Failure> {
    match outcome {
        Ok(report) => Ok((report, None)),
        Err(Interrupted { error, report }) => match report {
            Some(report) => Ok((*report, Some(error))),
            None => Err(error.into()),
        },
    }
}

/// Fails for a repository that looks empty although it may have lost its backups.
pub(crate) fn expect_manifests(repository: &Repository) -> Result<(), Failure> {
    match repository.is_missing_manifests()? {
        true => Err(Failure::ManifestsMissing),
        false => Ok(()),
    }
}

/// Without any damage, the objects may be intact.
const fn kind_of(code: u8) -> &'static str {
    match code {
        DAMAGED => "damaged objects",
        _ => "objects that cannot be used",
    }
}

/// On one line, because line breaks are escaped.
fn listed(ids: &[ObjectId]) -> String {
    let ids: Vec<_> = ids.iter().map(ObjectId::to_string).collect();
    ids.join(", ")
}

impl From<skugga_repo::Error> for Failure {
    fn from(error: skugga_repo::Error) -> Self {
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

    /// How a run ends that could not finish. Damage that it found outranks the reason, which is
    /// then a warning, so that a script learns of the damage.
    pub(crate) fn after(causes: &[Error], error: skugga_repo::Error) -> Result<(), Self> {
        let unfinished = Self::from(error);
        match Self::unless_intact(causes) {
            Err(damage) if damage.exit_code() == DAMAGED => {
                let warning = escape(&with_causes(&unfinished));
                let _ = writeln!(io::stderr(), "warning: the run did not finish: {warning}");
                Err(damage)
            }
            _ => Err(unfinished),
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
            | Self::ManifestsMissing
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
            Self::ManifestsMissing => DAMAGED,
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
        | Error::LeftOffline { source }
        | Error::PartlyForgotten { source, .. }
        | Error::PruneStopped { source, .. } => code(source),
        Error::Unsupported { .. }
        | Error::UnsupportedPartition { .. }
        | Error::InvalidTable { .. }
        | Error::Source { .. }
        | Error::Snapshot { .. }
        | Error::Target { .. }
        | Error::GuardRefused { .. }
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
mod tests;
