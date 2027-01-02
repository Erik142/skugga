use std::io::ErrorKind;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::refused::Place;
use crate::repository::RepositoryPlace;
use fake::{Ask, Done, Fake, FakeComputer, Images, NUMBER, State, Trouble};

mod fake;
mod in_use;
mod online;
#[cfg(windows)]
mod unknown_share;
mod writes;

/// As in write-guard NFR-02.
const LIMIT: Duration = Duration::from_secs(5);

/// As for a change that has no repository and no source.
fn decide_without_others(disk: &Fake, computer: FakeComputer) -> Result<Grant, Error> {
    let disk = disk.clone();
    let decision = Decision::new(NUMBER, computer, None);
    let opened = decision.open(move || disk.open())?;
    decision.examine(opened).map(|(_, grant)| grant)
}

fn decide_for(
    disk: &Fake,
    computer: FakeComputer,
    operation: &Operation,
) -> Result<AuthorisedDisk, Error> {
    let (first, second) = (disk.clone(), disk.clone());
    let decision = Decision::new(NUMBER, computer, Some(operation));
    decision.authorise(move || first.open(), move || second.open_for_writing())
}

const REPOSITORY: &str = r"E:\repository";

/// The repository is the only one of the fake computer.
fn repository() -> RepositoryPlace {
    const ID: [u8; 16] = [4; 16];
    RepositoryPlace {
        path: "repository".into(),
        id: ID,
        read_id: |folder| Ok((folder == Path::new(REPOSITORY)).then_some(ID)),
    }
}

fn restore() -> Operation {
    Operation::restore(repository())
}

fn request(disk: &Fake) -> Error {
    let computer = FakeComputer::new(&disk.state().troubles);
    decide_for(disk, computer, &restore()).unwrap_err()
}

/// The condition that the disk was refused for.
fn reason(disk: &Fake) -> Reason {
    reason_of(request(disk))
}

fn reason_of(error: Error) -> Reason {
    match error {
        Error::GuardRefused(GuardRefused { disk, reason }) => {
            assert_eq!(disk, NUMBER);
            reason
        }
        error => panic!("{error:?}"),
    }
}

const fn failed(query: Query) -> Reason {
    let why = NoAnswer::Failed(None);
    Reason::Unanswered { query, why }
}

const fn unknown(place: Place) -> Reason {
    let why = NoAnswer::Failed(None);
    Reason::PlaceUnknown { place, why }
}

/// The same refusal, for a question that was not answered in time.
fn timed_out(reason: Reason) -> Reason {
    let why = NoAnswer::TimedOut;
    match reason {
        Reason::Unanswered { query, .. } => Reason::Unanswered { query, why },
        Reason::PlaceUnknown { place, .. } => Reason::PlaceUnknown { place, why },
        other => panic!("{other:?}"),
    }
}

/// What is refused if this question has no answer.
const REFUSALS: [(Ask, Reason); 12] = [
    (Ask::Open, failed(Query::DiskNumber)),
    (Ask::Number, failed(Query::DiskNumber)),
    (Ask::Description, failed(Query::BusType)),
    (Ask::Geometry, failed(Query::Size)),
    (Ask::Size, failed(Query::Size)),
    (Ask::SectorSize, failed(Query::SectorSize)),
    (Ask::Layout, failed(Query::DiskGuid)),
    (Ask::BackingImages, failed(Query::BackingFile)),
    (Ask::Windows, unknown(Place::Windows)),
    (Ask::Boot, unknown(Place::Boot)),
    (Ask::PageFiles, unknown(Place::PageFile)),
    (Ask::Repository, unknown(Place::Repository)),
];

#[test]
fn disk_of_the_ledger_passes_if_the_operation_uses_no_other_disk() {
    let images = Images::new();
    let grant = decide_without_others(&images.disk(&[]), FakeComputer::new(&[])).unwrap();
    assert_eq!(grant.disk(), NUMBER);
}

#[test]
fn disk_with_a_part_of_windows_is_protected() {
    let images = Images::new();
    let places = [Place::Windows, Place::Boot, Place::PageFile];
    for (at, place) in places.into_iter().enumerate() {
        let mut computer = FakeComputer::new(&[]);
        computer.disks[at].2 = NUMBER;
        let error = decide_without_others(&images.disk(&[]), computer).unwrap_err();
        assert_eq!(reason_of(error), Reason::Protected(place));
    }
}

#[test]
fn disk_with_the_repository_or_the_source_is_protected() {
    let images = Images::new();
    let decide = |repository, operation: Operation| {
        let mut computer = FakeComputer::new(&[]);
        computer.disks[3].2 = repository;
        decide_for(&images.disk(&[]), computer, &operation)
    };
    assert_eq!(decide(3, restore()).unwrap().number(), NUMBER);
    let clone = |source| Operation::clone(repository(), source);
    assert_eq!(decide(3, clone(NUMBER + 1)).unwrap().number(), NUMBER);

    let error = decide(NUMBER, restore()).unwrap_err();
    assert_eq!(reason_of(error), Reason::Protected(Place::Repository));
    let error = decide(3, clone(NUMBER)).unwrap_err();
    assert_eq!(reason_of(error), Reason::Protected(Place::Source));
}

#[test]
fn disk_that_does_not_exist_is_an_invalid_argument() {
    let trouble = Trouble::Fails(ErrorKind::NotFound);
    let error = request(&Images::new().disk(&[(Ask::Open, trouble)]));
    let is_expected = matches!(error, Error::InvalidArgument { disk: NUMBER });
    assert!(is_expected, "{error:?}");
}

#[test]
fn refused_access_names_administrator_rights() {
    let trouble = Trouble::Fails(ErrorKind::PermissionDenied);
    let error = request(&Images::new().disk(&[(Ask::Open, trouble)]));
    let is_expected = matches!(error, Error::Target { disk: NUMBER, .. });
    assert!(is_expected, "{error:?}");
    assert!(error.to_string().contains("administrator rights"));
}

/// Another program can have the disk open for itself, for example.
#[test]
fn disk_that_cannot_be_opened_for_writing_has_an_error_of_its_own() {
    let images = Images::new();
    let request = |trouble| request(&images.disk(&[(Ask::OpenForWriting, trouble)]));

    for trouble in [Trouble::Fails(ErrorKind::Other), Trouble::Takes(LIMIT * 4)] {
        let error = request(trouble);
        let is_expected = matches!(error, Error::OpenForWriting { disk: NUMBER, .. });
        assert!(is_expected, "{trouble:?}: {error:?}");
    }
    // These say the same as before the decision.
    let error = request(Trouble::Fails(ErrorKind::PermissionDenied));
    assert!(matches!(error, Error::Target { .. }), "{error:?}");
    let error = request(Trouble::Fails(ErrorKind::NotFound));
    assert!(matches!(error, Error::InvalidArgument { .. }), "{error:?}");
}

#[test]
fn query_that_fails_is_named() {
    let images = Images::new();
    for (ask, expected) in REFUSALS {
        let disk = images.disk(&[(ask, Trouble::Fails(ErrorKind::Other))]);
        assert_eq!(reason(&disk), expected, "{ask:?}");
    }
    // Only opening tells whether the disk exists and may be used.
    for kind in [ErrorKind::NotFound, ErrorKind::PermissionDenied] {
        let disk = images.disk(&[(Ask::Number, Trouble::Fails(kind))]);
        assert_eq!(reason(&disk), failed(Query::DiskNumber), "{kind}");
    }
}

#[test]
fn query_that_takes_too_long_is_named_in_time() {
    let images = Images::new();
    let long = Trouble::Takes(LIMIT * 4);
    // Neither of these is too long alone.
    let half = Trouble::Takes(LIMIT * 3 / 5);
    let mut cases = REFUSALS
        .map(|(ask, reason)| (vec![(ask, long)], timed_out(reason)))
        .to_vec();
    cases.push((vec![(Ask::Ledger, long)], Reason::NotInLedger));
    cases.push((
        vec![(Ask::Number, half), (Ask::Size, half)],
        timed_out(failed(Query::Size)),
    ));

    // At the same time, because each takes as long as the limit.
    thread::scope(|scope| {
        for (troubles, expected) in &cases {
            let disk = images.disk(troubles);
            scope.spawn(move || assert_refused_in_time(&disk, *expected));
        }
    });
}

fn assert_refused_in_time(disk: &Fake, expected: Reason) {
    let troubles = format!("{:?}", disk.state().troubles);
    let started = Instant::now();
    assert_eq!(reason(disk), expected, "{troubles}");
    let time = started.elapsed();
    let limits = LIMIT..LIMIT * 3 / 2;
    assert!(limits.contains(&time), "{troubles}: {time:?}");
}
