//! When an authorised disk may return online, and what can be done with one besides writing.

use super::fake::content_at;
use super::writes::{CHANGES, SECTOR, authorise, done};
use super::*;

const OTHER: Trouble = Trouble::Fails(ErrorKind::Other);

#[test]
fn unwritten_disk_returns_online() {
    let images = Images::new();
    let disk = images.disk(&[]);
    let mut authorised = authorise(&disk);
    authorised.take_offline().unwrap();
    authorised.flush().unwrap();
    authorised.bring_online().unwrap();
    let expected = [
        Done::OpenedForWriting,
        Done::TakenOffline,
        Done::Flushed,
        Done::BroughtOnline,
    ];
    assert_eq!(done(&disk), expected);
}

#[test]
fn disk_with_another_identity_does_not_return_online() {
    for (what, change) in CHANGES {
        let images = Images::new();
        let disk = images.disk(&[]);
        let mut authorised = authorise(&disk);
        authorised.take_offline().unwrap();
        change(&mut disk.state(), &images);
        let error = authorised.bring_online().unwrap_err();
        assert_eq!(reason_of(error), Reason::IdentityChanged, "{what}");
        let expected = [Done::OpenedForWriting, Done::TakenOffline];
        assert_eq!(done(&disk), expected, "{what}");
    }
}

/// Disk-restore FR-09. A part of a write that failed may be on the disk.
#[test]
fn disk_does_not_return_online_after_an_attempt_to_write() {
    for troubles in [&[][..], &[(Ask::Write, OTHER)]] {
        let images = Images::new();
        let disk = images.disk(troubles);
        let mut authorised = authorise(&disk);
        authorised.take_offline().unwrap();
        let written = authorised.write_at(0, &SECTOR);
        assert_eq!(written.is_ok(), troubles.is_empty());

        let error = authorised.bring_online().unwrap_err();
        let is_expected = matches!(error, Error::StaysOffline { disk: NUMBER });
        assert!(is_expected, "{troubles:?}: {error:?}");
        assert!(!done(&disk).contains(&Done::BroughtOnline), "{troubles:?}");
    }
}

/// Nothing was sent to the disk then.
#[test]
fn refused_write_is_no_attempt() {
    let images = Images::new();
    let disk = images.disk(&[]);
    let mut authorised = authorise(&disk);
    disk.state().size += 512;
    let error = authorised.write_at(0, &SECTOR).unwrap_err();
    assert_eq!(reason_of(error), Reason::IdentityChanged);

    disk.state().size -= 512;
    authorised.bring_online().unwrap();
    assert_eq!(done(&disk), [Done::OpenedForWriting, Done::BroughtOnline]);
}

#[test]
fn authorised_disk_says_what_it_was() {
    let images = Images::new();
    for is_online in [true, false] {
        let disk = images.disk(&[]);
        disk.state().is_online = is_online;
        let authorised = authorise(&disk);
        disk.state().is_online = !is_online;
        assert_eq!(authorised.was_online(), is_online);
        // As the disk states it, with the spaces that fill it up.
        assert_eq!(authorised.model(), Some("Virtual Disk    "));
    }
    // It could not be left as it was.
    let disk = images.disk(&[(Ask::IsOnline, OTHER)]);
    assert_eq!(reason(&disk), failed(Query::Online));
}

#[test]
fn disk_is_read_where_it_was_asked_for() {
    let images = Images::new();
    let authorised = authorise(&images.disk(&[]));
    let mut sector = [0; 512];
    authorised.read_at(1024, &mut sector).unwrap();
    assert_eq!(sector, [content_at(1024); 512]);
}

/// How an error names itself, without its cause.
#[test]
fn what_the_disk_does_not_do_is_reported() {
    type Use = fn(&mut AuthorisedDisk) -> Result<(), Error>;
    let uses: [(Ask, Use, &str); 4] = [
        (
            Ask::BringOnline,
            |disk| disk.bring_online(),
            "bringing disk 7 online failed",
        ),
        (
            Ask::Read,
            |disk| disk.read_at(1024, &mut [0; 512]),
            "reading from disk 7 at offset 1024 failed",
        ),
        (Ask::Flush, |disk| disk.flush(), "flushing disk 7 failed"),
        (
            Ask::RereadTable,
            |disk| disk.reread_table(),
            "rereading the partition table of disk 7 failed",
        ),
    ];
    let images = Images::new();
    for (ask, use_it, message) in uses {
        let disk = images.disk(&[(ask, OTHER)]);
        let error = use_it(&mut authorise(&disk)).unwrap_err();
        assert_eq!(error.to_string(), message);
        assert_eq!(done(&disk), [Done::OpenedForWriting], "{ask:?}");
    }
}
