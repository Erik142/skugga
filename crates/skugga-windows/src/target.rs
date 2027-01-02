//! A disk of the running Windows, as the target of a restore.

use std::io;

use skugga_engine::Error;
use skugga_engine::error::TargetOp;
use skugga_engine::target_disk::{DiskError, TargetDescription, TargetDisk};
use skugga_guard::{
    AuthorisedDisk, Error as GuardError, GuardRefused, Operation, RepositoryPlace, authorize,
};
use skugga_repo::Repository;

use crate::answers::short_text;
use crate::disk::read_id;

/// A disk that the write guard has accepted, and that no other restore can have at the same time.
pub struct WindowsTarget {
    disk: AuthorisedDisk,
}

impl WindowsTarget {
    /// `number` is the one that Windows gives the disk. Refuses every disk that the guard refuses,
    /// such as that of `repository`. Changes nothing.
    pub fn authorise(number: u32, repository: &Repository) -> Result<Self, Error> {
        let Some(path) = repository.directory() else {
            return Err(Error::InvalidArgument {
                detail: "it is not known where the repository is".into(),
            });
        };
        let operation = Operation::restore(RepositoryPlace {
            path: path.to_owned(),
            id: *repository.id().as_bytes(),
            read_id,
        });
        let disk = authorize(number, &operation).map_err(not_authorised)?;
        Ok(Self { disk })
    }
}

impl TargetDisk for WindowsTarget {
    fn describe(&self) -> TargetDescription {
        let identity = self.disk.identity();
        TargetDescription {
            number: self.disk.number(),
            model: short_text(self.disk.model().unwrap_or_default()),
            serial_number: identity.serial_number.as_deref().map(short_text),
            len: identity.size,
            sector_size: identity.sector_size,
            was_online: self.disk.was_online(),
        }
    }

    fn take_offline(&mut self) -> Result<(), DiskError> {
        self.disk.take_offline().map_err(not_changed)
    }

    fn bring_online(&mut self) -> Result<(), DiskError> {
        self.disk.bring_online().map_err(not_changed)
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        Ok(self.disk.read_at(offset, buf).map_err(not_changed)?)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<(), DiskError> {
        self.disk.write_at(offset, bytes).map_err(not_changed)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(self.disk.flush().map_err(not_changed)?)
    }
}

/// Why there is no authorised disk.
fn not_authorised(error: GuardError) -> Error {
    let invalid = |detail: String| Error::InvalidArgument {
        detail: detail.into(),
    };
    match error {
        GuardError::InvalidArgument { disk } => invalid(format!("disk {disk} does not exist")),
        GuardError::InUse { disk } => invalid(format!("another restore uses disk {disk}")),
        GuardError::GuardRefused(GuardRefused { disk, reason }) => Error::GuardRefused {
            disk,
            reason: reason.to_string(),
        },
        // The whole error, because it can say that administrator rights are needed.
        error @ (GuardError::Target { .. }
        | GuardError::OpenForWriting { .. }
        | GuardError::Offline { .. }
        | GuardError::Online { .. }
        | GuardError::StaysOffline { .. }
        | GuardError::Read { .. }
        | GuardError::Write { .. }
        | GuardError::Flush { .. }
        | GuardError::RereadTable { .. }) => Error::Target {
            op: TargetOp::Open,
            source: io::Error::other(error),
        },
    }
}

/// Why an authorised disk did not do something. The engine adds what that was.
fn not_changed(error: GuardError) -> DiskError {
    match error {
        GuardError::GuardRefused(GuardRefused { reason, .. }) => DiskError::Refused {
            reason: reason.to_string(),
        },
        error @ (GuardError::InvalidArgument { .. }
        | GuardError::InUse { .. }
        | GuardError::StaysOffline { .. }) => DiskError::Refused {
            reason: error.to_string(),
        },
        GuardError::Target { source, .. }
        | GuardError::OpenForWriting { source, .. }
        | GuardError::Offline { source, .. }
        | GuardError::Online { source, .. }
        | GuardError::Read { source, .. }
        | GuardError::Write { source, .. }
        | GuardError::Flush { source, .. }
        | GuardError::RereadTable { source, .. } => DiskError::Failed(source),
    }
}

#[cfg(test)]
mod tests {
    use skugga_guard::Reason;

    use super::*;

    /// `ERROR_ACCESS_DENIED`.
    fn denied() -> io::Error {
        io::Error::from_raw_os_error(5)
    }

    fn refused() -> GuardError {
        let reason = Reason::NotInLedger;
        GuardRefused { disk: 7, reason }.into()
    }

    #[test]
    fn missing_disk_and_one_in_use_are_invalid_arguments() {
        for (error, expected) in [
            (
                GuardError::InvalidArgument { disk: 7 },
                "invalid argument: disk 7 does not exist",
            ),
            (
                GuardError::InUse { disk: 7 },
                "invalid argument: another restore uses disk 7",
            ),
        ] {
            let error = not_authorised(error);
            assert!(matches!(error, Error::InvalidArgument { .. }), "{error:?}");
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn refusal_keeps_its_reason() {
        let expected = Reason::NotInLedger.to_string();
        let error = not_authorised(refused());
        assert!(
            matches!(&error, Error::GuardRefused { disk: 7, reason } if *reason == expected),
            "{error:?}"
        );
        let error = not_changed(refused());
        assert!(
            matches!(&error, DiskError::Refused { reason } if *reason == expected),
            "{error:?}"
        );
        let error = not_changed(GuardError::StaysOffline { disk: 7 });
        assert!(matches!(error, DiskError::Refused { .. }), "{error:?}");
    }

    #[test]
    fn missing_rights_are_named() {
        let source = denied();
        let error = not_authorised(GuardError::Target { disk: 7, source });
        let Error::Target { op, source } = error else {
            panic!("{error:?}");
        };
        assert_eq!(op, TargetOp::Open);
        let text = source.to_string();
        assert!(text.contains("administrator"), "{text}");
    }

    #[test]
    fn failed_write_keeps_the_code_of_windows() {
        let error = not_changed(GuardError::Write {
            disk: 7,
            offset: 512,
            source: denied(),
        });
        assert!(
            matches!(&error, DiskError::Failed(source) if source.raw_os_error() == Some(5)),
            "{error:?}"
        );
    }
}
