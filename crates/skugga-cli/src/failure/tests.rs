use std::io;

use skugga_engine::disk::{HResult, SnapshotStage};
use skugga_engine::error::TargetOp;
use skugga_format::Feature;
use skugga_format::gpt::TableCopy;
use skugga_repo::error::{MissingObject, Remedy, StorageOp};
use skugga_repo::storage::ObjectName;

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

fn guard_refused() -> Error {
    Error::GuardRefused {
        disk: 7,
        reason: "it holds a page file".into(),
    }
}

fn left_offline(cause: Error) -> Error {
    Error::LeftOffline {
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

fn unreadable_source() -> Error {
    Error::Source {
        offset: 0,
        source: io::Error::other(""),
    }
}

fn unsupported_partition() -> Error {
    Error::UnsupportedPartition {
        partition: 1,
        what: "",
    }
}

fn no_privileges() -> Error {
    Error::Snapshot {
        stage: SnapshotStage::Privileges,
        code: HResult(0x8007_0005),
    }
}

#[test]
fn every_error_has_its_exit_code() {
    let io = || io::Error::other("");
    let missing = MissingObject::File(ObjectName::Config);
    let table = TableCopy::Primary;
    let cases = [
        (Error::InvalidArgument { detail: "".into() }, 2),
        (Error::Unsupported { what: "" }, 1),
        (Error::InvalidTable { table, detail: "" }, 1),
        (unreadable_source(), 1),
        (unsupported_partition(), 1),
        (no_privileges(), 1),
        (target_full(), 1),
        (guard_refused(), 1),
        (left_offline(guard_refused()), 1),
        (left_offline(unreadable()), 1),
        (left_offline(corrupt()), 3),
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
fn message_says_that_a_disk_was_left_offline() {
    assert_eq!(
        Failure::from(left_offline(guard_refused())).message("cannot restore"),
        "cannot restore: nothing was written, but the disk could not be brought online again: \
         disk 7 may not be written: it holds a page file"
    );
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
