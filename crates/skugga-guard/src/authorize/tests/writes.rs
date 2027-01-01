//! What happens to a disk after the decision, and that nothing happens to it before.

use std::fs;
use std::sync::Arc;

use skugga_os::PartitionType;

use super::*;

pub const SECTOR: [u8; 512] = [0xA5; 512];

pub fn authorise(disk: &Fake) -> AuthorisedDisk {
    decide_for(disk, FakeComputer::new(&[]), &restore()).unwrap()
}

pub fn done(disk: &Fake) -> Vec<Done> {
    disk.state().done.clone()
}

/// Each makes another disk of the one that has the number.
pub type Change = fn(&mut State, &Images);

pub const CHANGES: [(&str, Change); 5] = [
    ("size", |disk, _| disk.size += 512),
    ("serial number", |disk, _| {
        disk.serial_number = Some("S1".to_owned());
    }),
    ("disk GUID", |disk, _| disk.guid = Some([1; 16])),
    ("backing file", |disk, images| {
        disk.images[0].path = images.path("b.vhdx");
    }),
    ("backing file with the same path", |_, images| {
        fs::rename(images.path("b.vhdx"), images.path("a.vhdx")).unwrap();
    }),
];

/// Write-guard AC-11. There is no restore to a disk yet, so this does what one starts with.
#[test]
fn changed_identity_stops_before_the_first_write() {
    for (what, change) in CHANGES {
        let images = Images::new();
        let disk = images.disk(&[]);
        let mut authorised = authorise(&disk);
        change(&mut disk.state(), &images);
        let error = authorised.take_offline().unwrap_err();
        assert_eq!(reason_of(error), Reason::IdentityChanged, "{what}, before");
        let error = authorised.write_at(0, &SECTOR).unwrap_err();
        assert_eq!(reason_of(error), Reason::IdentityChanged, "{what}, before");
        assert_eq!(done(&disk), [Done::OpenedForWriting], "{what}, before");

        let images = Images::new();
        let disk = images.disk(&[]);
        let mut authorised = authorise(&disk);
        authorised.take_offline().unwrap();
        change(&mut disk.state(), &images);
        let error = authorised.write_at(0, &SECTOR).unwrap_err();
        assert_eq!(reason_of(error), Reason::IdentityChanged, "{what}, after");
        let expected = [Done::OpenedForWriting, Done::TakenOffline];
        assert_eq!(done(&disk), expected, "{what}, after");
    }
}

#[test]
fn disk_that_joins_a_pool_is_not_changed() {
    let images = Images::new();
    let disk = images.disk(&[]);
    let mut authorised = authorise(&disk);
    disk.state().partitions.push(PartitionType::Mbr(0x42));
    let error = authorised.take_offline().unwrap_err();
    assert_eq!(reason_of(error), Reason::PoolMember);
    let error = authorised.write_at(0, &SECTOR).unwrap_err();
    assert_eq!(reason_of(error), Reason::PoolMember);
    assert_eq!(done(&disk), [Done::OpenedForWriting]);
}

#[test]
fn disk_that_no_longer_answers_is_not_changed() {
    let images = Images::new();
    let disk = images.disk(&[]);
    let mut authorised = authorise(&disk);
    let gone = (Ask::Number, Trouble::Fails(ErrorKind::Other));
    disk.state().troubles.push(gone);

    let error = authorised.take_offline().unwrap_err();
    assert_eq!(reason_of(error), failed(Query::DiskNumber));
    let error = authorised.write_at(0, &SECTOR).unwrap_err();
    assert_eq!(reason_of(error), failed(Query::DiskNumber));
    assert_eq!(done(&disk), [Done::OpenedForWriting]);
}

/// The first write of a restore erases the partition table, and with it the disk GUID.
#[test]
fn identity_may_change_after_the_first_write() {
    let images = Images::new();
    let disk = images.disk(&[]);
    disk.state().guid = Some([1; 16]);
    let mut authorised = authorise(&disk);
    assert_eq!(authorised.identity().disk_guid, Some([1; 16]));

    authorised.take_offline().unwrap();
    authorised.write_at(0, &SECTOR).unwrap();
    disk.state().guid = None;
    authorised.write_at(512, &SECTOR[..1]).unwrap();

    let expected = [
        Done::OpenedForWriting,
        Done::TakenOffline,
        Done::Written(0, SECTOR.to_vec()),
        Done::Written(512, SECTOR[..1].to_vec()),
    ];
    assert_eq!(done(&disk), expected);
}

#[test]
fn identity_is_compared_again_after_a_failed_first_write() {
    let images = Images::new();
    let disk = images.disk(&[(Ask::Write, Trouble::Fails(ErrorKind::Other))]);
    let mut authorised = authorise(&disk);
    let error = authorised.write_at(1024, &SECTOR).unwrap_err();
    let is_expected = matches!(
        error,
        Error::Write {
            disk: NUMBER,
            offset: 1024,
            ..
        }
    );
    assert!(is_expected, "{error:?}");

    disk.state().troubles.clear();
    disk.state().size += 512;
    let error = authorised.write_at(1024, &SECTOR).unwrap_err();
    assert_eq!(reason_of(error), Reason::IdentityChanged);
    assert_eq!(done(&disk), [Done::OpenedForWriting]);
}

#[test]
fn disk_that_stays_online_is_reported() {
    let images = Images::new();
    let disk = images.disk(&[(Ask::TakeOffline, Trouble::Fails(ErrorKind::Other))]);
    let error = authorise(&disk).take_offline().unwrap_err();
    let is_expected = matches!(error, Error::Offline { disk: NUMBER, .. });
    assert!(is_expected, "{error:?}");
    assert_eq!(done(&disk), [Done::OpenedForWriting]);
}

/// The disk is examined once more, on the handle that writes it.
#[test]
fn disk_that_changes_before_it_is_opened_for_writing_is_refused() {
    for (what, change) in CHANGES {
        let images = Arc::new(Images::new());
        let disk = images.disk(&[]);
        let (first, second, folder) = (disk.clone(), disk.clone(), Arc::clone(&images));
        let open_another = move || {
            change(&mut second.state(), &folder);
            second.open_for_writing()
        };
        let operation = restore();
        let decision = Decision::new(NUMBER, FakeComputer::new(&[]), Some(&operation));

        let error = decision
            .authorise(move || first.open(), open_another)
            .unwrap_err();

        let expected = if what.starts_with("backing file") {
            Reason::NotInLedger
        } else {
            Reason::IdentityChanged
        };
        assert_eq!(reason_of(error), expected, "{what}");
        assert_eq!(done(&disk), [Done::OpenedForWriting], "{what}");
    }
}

#[test]
fn refused_disk_is_never_opened_for_writing() {
    let images = Images::new();
    let assert_untouched = |disk: &Fake, computer, what: &str| {
        let result = decide_for(disk, computer, &restore());
        assert!(result.is_err(), "{what}");
        assert_eq!(done(disk), [], "{what}");
    };

    for (ask, _) in REFUSALS {
        for kind in [
            ErrorKind::NotFound,
            ErrorKind::PermissionDenied,
            ErrorKind::Other,
        ] {
            let trouble = [(ask, Trouble::Fails(kind))];
            let computer = FakeComputer::new(&trouble);
            assert_untouched(&images.disk(&trouble), computer, &format!("{trouble:?}"));
        }
    }
    for at in 0..4 {
        let mut computer = FakeComputer::new(&[]);
        computer.disks[at].2 = NUMBER;
        assert_untouched(&images.disk(&[]), computer, &format!("place {at}"));
    }
    let unlisted = images.disk(&[]);
    unlisted.state().ledger.clear();
    assert_untouched(&unlisted, FakeComputer::new(&[]), "not in the ledger");
    let member = images.disk(&[]);
    let pool = PartitionType::Gpt(0xE75CAF8F_F680_4CEE_AFA3_B001E56EFC2D);
    member.state().partitions.push(pool);
    assert_untouched(&member, FakeComputer::new(&[]), "a member of a pool");
    let child = images.disk(&[]);
    child.state().images[0].ancestors = 1;
    assert_untouched(&child, FakeComputer::new(&[]), "a differencing disk");
}

/// A check is no reason to ask for write access.
#[test]
fn checked_disk_is_not_opened_for_writing() {
    let images = Images::new();
    let disk = images.disk(&[]);
    let grant = decide_without_others(&disk, FakeComputer::new(&[])).unwrap();
    assert_eq!(grant.disk(), NUMBER);
    assert_eq!(done(&disk), []);
}
