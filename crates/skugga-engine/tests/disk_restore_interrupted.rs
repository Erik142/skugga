//! A restore to a disk that fails at any point leaves no disk that looks complete (disk-restore FR-12
//! to FR-14, FR-19, BR-01, BR-05).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-repo/tests/common/mod.rs"]
mod common;
#[path = "support/fake_target_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_target_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "support/overwritten_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod overwritten_disk;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_disk;
#[path = "support/tables.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod tables;

use std::rc::Rc;

use common::verified::open_logged;
use fake_target_disk::{Event, Fault, REPLACED};
use overwritten_disk::{Overwritten, State, flushes};
use skugga_engine::Error;
use skugga_engine::error::TargetOp;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{LocalStorage, LockMode, LockName, Storage};
use stored_disk::restore_from;

/// What the table of phases in the specification says about a restore of whose events only the first
/// `kept` have an effect.
fn allowed_state(kept: usize, events: &[Event]) -> State {
    let [erased, content, _, all] = flushes(events);
    match kept {
        // Going offline comes before the first write.
        0 | 1 => State::Unchanged,
        // The end of the disk is erased right before the first flush.
        _ if kept < erased - 1 => State::OldBackupTable,
        _ if kept <= content => State::NoTable,
        // The write of the primary table is the last event but one.
        _ if kept < all - 1 => State::BackupTable,
        _ => State::Complete,
    }
}

/// The step at which a restore fails if this event does.
fn failed_step(position: usize, events: &[Event]) -> TargetOp {
    let [erased, ..] = flushes(events);
    match events[position] {
        Event::Offline => TargetOp::TakeOffline,
        Event::Write { offset, .. } if position < erased => TargetOp::Erase { offset },
        Event::Write { offset, .. } => TargetOp::Write { offset },
        Event::Flush => TargetOp::Flush,
        Event::Online => panic!("a restore that succeeds does not bring the disk online"),
    }
}

/// Fails unless the error names the step that failed, and says that the target is incomplete once
/// the first write was tried.
fn expect_reported(result: Result<(), Error>, stop: usize, events: &[Event], case: &str) {
    if stop == events.len() {
        return result.unwrap_or_else(|error| panic!("{case}: {error:?}"));
    }
    let (cause, is_incomplete) = match result {
        Err(Error::IncompleteTarget { source }) => (*source, true),
        Err(error) => (error, false),
        Ok(()) => panic!("{case}: success"),
    };
    assert_eq!(is_incomplete, stop > 0, "{case}: {cause:?}");
    let Error::Target { op, .. } = cause else {
        panic!("{case}: {cause:?}");
    };
    assert_eq!(op, failed_step(stop, events), "{case}");
}

/// Stops a restore after `stop` of these events, and then loses what was not flushed or does not.
fn expect_safe_stop(scenario: &Overwritten, events: &[Event], stop: usize, is_lost: bool) {
    let all = events.len();
    let case = format!("after {stop} of {all} events, unflushed is lost: {is_lost}");
    let mut disk = scenario.disk();
    disk.stop_after = Some(stop);

    let result = scenario.stored.restore(&mut disk);

    expect_reported(result.map(drop), stop, events, &case);
    assert_eq!(disk.events, events[..stop], "{case}");
    assert_eq!(disk.is_online, stop == 0, "{case}");
    let mut kept = stop;
    if is_lost {
        disk.lose_unflushed();
        let flushed = flushes(events).into_iter().filter(|it| *it <= stop);
        kept = flushed.max().unwrap_or(0);
    }
    let state = scenario.state(&disk, &case);
    assert_eq!(state, allowed_state(kept, events), "{case}");
    scenario.repeat(disk, &case);
}

#[test]
fn interrupted_disk_never_looks_complete() {
    let scenario = Overwritten::new();
    let events = scenario.events();
    // Going offline, three writes that erase, a flush, some chunks and a flush, and both tables with
    // a flush after each.
    let [erased, content, backup, all] = flushes(&events);
    assert_eq!((erased, backup, all), (5, content + 2, content + 4));
    assert_eq!(all, events.len());
    assert!(content > erased + 20, "{content}");

    for stop in 0..=events.len() {
        for is_lost in [false, true] {
            expect_safe_stop(&scenario, &events, stop, is_lost);
        }
    }
}

/// Restores to a disk that has this fault from the start.
fn not_taken_offline(scenario: &Overwritten, fault: Fault, was_online: bool) -> Error {
    let case = format!("{fault:?}, was online: {was_online}");
    let mut disk = scenario.disk_that_was(was_online);
    disk.fault.set(Some(fault));

    let result = scenario.stored.restore(&mut disk);

    assert_eq!(disk.events, [], "{case}");
    assert_eq!(disk.is_online, was_online, "{case}");
    assert_eq!(scenario.state(&disk, &case), State::Unchanged, "{case}");
    result.expect_err(&case)
}

#[test]
fn disk_that_cannot_be_taken_offline_is_not_changed() {
    let scenario = Overwritten::new();
    for was_online in [true, false] {
        let error = not_taken_offline(&scenario, Fault::StaysOnline, was_online);
        let step = TargetOp::TakeOffline;
        assert!(
            matches!(&error, Error::Target { op, .. } if *op == step),
            "{error:?}"
        );

        let error = not_taken_offline(&scenario, Fault::Replaced, was_online);
        assert!(
            matches!(&error, Error::GuardRefused { disk: 7, reason } if reason == REPLACED),
            "{error:?}"
        );
    }
}

/// Restores to a disk that goes offline without saying so, and then has the other fault.
fn taken_offline_unconfirmed(
    scenario: &Overwritten,
    was_online: bool,
    then: Option<Fault>,
) -> (Error, Vec<Event>) {
    let mut disk = scenario.disk_that_was(was_online);
    disk.fault.set(Some(Fault::Unconfirmed));
    let fault = Rc::clone(&disk.fault);
    disk.after_offline = Box::new(move || fault.set(then));

    let result = scenario.stored.restore(&mut disk);

    assert_eq!(scenario.state(&disk, "unconfirmed"), State::Unchanged);
    (result.unwrap_err(), disk.events)
}

/// Otherwise it would stay offline although nothing was written (disk-restore FR-12).
#[test]
fn disk_that_went_offline_without_an_answer_is_brought_online() {
    let scenario = Overwritten::new();
    let is_named = |error: &Error| {
        let step = TargetOp::TakeOffline;
        matches!(error, Error::Target { op, .. } if *op == step)
    };

    let (error, events) = taken_offline_unconfirmed(&scenario, true, None);
    assert!(is_named(&error), "{error:?}");
    assert_eq!(events, [Event::Offline, Event::Online]);

    let (error, events) = taken_offline_unconfirmed(&scenario, false, None);
    assert!(is_named(&error), "{error:?}");
    assert_eq!(events, [Event::Offline]);

    for then in [Fault::StaysOffline, Fault::Replaced] {
        let (error, events) = taken_offline_unconfirmed(&scenario, true, Some(then));
        let Error::LeftOffline { source } = error else {
            panic!("{then:?}: {error:?}");
        };
        assert!(is_named(&source), "{then:?}: {source:?}");
        assert_eq!(events, [Event::Offline], "{then:?}");
    }
}

/// Cancels a restore once the disk is offline, which then cannot be brought online.
fn cancelled_offline(scenario: &Overwritten, was_online: bool) -> Error {
    let cancel = CancelToken::default();
    let mut disk = scenario.disk_that_was(was_online);
    let (token, fault) = (cancel.clone(), Rc::clone(&disk.fault));
    disk.after_offline = Box::new(move || {
        token.cancel();
        fault.set(Some(Fault::StaysOffline));
    });
    let stored = &scenario.stored;

    let result = restore_from(&stored.repository, &stored.id, &mut disk, &cancel);

    assert_eq!(disk.events, [Event::Offline]);
    assert_eq!(scenario.state(&disk, "cancelled"), State::Unchanged);
    result.unwrap_err()
}

#[test]
fn disk_that_cannot_be_brought_online_again_is_reported() {
    let scenario = Overwritten::new();
    let error = cancelled_offline(&scenario, true);
    assert_eq!(
        error.to_string(),
        "nothing was written, but the disk could not be brought online again"
    );
    let Error::LeftOffline { source } = error else {
        panic!("{error:?}");
    };
    assert!(matches!(*source, Error::Cancelled), "{source:?}");

    // Nobody tries to, because it was offline before.
    let error = cancelled_offline(&scenario, false);
    assert!(matches!(error, Error::Cancelled), "{error:?}");
}

#[test]
fn disk_is_not_changed_while_a_prune_deletes() {
    let scenario = Overwritten::new();
    let storage = LocalStorage::new(scenario.stored.root.path());
    // As a prune does before it deletes packs.
    let lock = storage.lock(LockName::Readers, LockMode::Exclusive);
    let lock = lock.unwrap().unwrap();
    let mut disk = scenario.disk();

    let result = scenario.stored.restore(&mut disk);

    assert!(matches!(result, Err(Error::Locked)), "{result:?}");
    assert_eq!(disk.events, []);
    assert!(disk.is_online);
    assert_eq!(scenario.state(&disk, "locked"), State::Unchanged);
    drop(lock);
    scenario.repeat(disk, "after the prune");
}

/// From the first write on, stopping would only cost the disk (windows-storage FR-24).
#[test]
fn restore_to_a_disk_goes_on_after_a_lost_lock() {
    let scenario = Overwritten::new();
    let (repository, faults) = open_logged(scenario.stored.root.path());
    let mut disk = scenario.disk();
    disk.before = Box::new(move |events| {
        if events == 2 {
            faults.lose_lock(LockName::Readers);
        }
    });

    let cancel = CancelToken::default();
    restore_from(&repository, &scenario.stored.id, &mut disk, &cancel).unwrap();

    assert_eq!(scenario.state(&disk, "lost lock"), State::Complete);
}
