use std::io::ErrorKind;
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::refused::Place;
use crate::repository::RepositoryPlace;
use fake::{Ask, Done, Fake, FakeComputer, Images, NUMBER, State, Trouble};

mod fake;
mod writes;

/// As in write-guard NFR-02.
const LIMIT: Duration = Duration::from_secs(5);

/// As for a change that has no repository and no source.
fn decide_without_others(disk: &Fake, computer: FakeComputer) -> Result<Grant, Error> {
    let disk = disk.clone();
    let decision = Decision::new(NUMBER, computer, None);
    decision
        .examine(move || disk.open())
        .map(|(_, grant)| grant)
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

fn restore() -> Operation {
    Operation::new(RepositoryPlace {
        path: "repository".into(),
        id: [0; 16],
        read_id: |_| Ok(None),
    })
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
    let why = NoAnswer::Failed;
    Reason::Unanswered { query, why }
}

const fn unknown(place: Place) -> Reason {
    let why = NoAnswer::Failed;
    Reason::PlaceUnknown { place, why }
}

/// What is refused if this question has no answer.
const REFUSALS: [(Ask, Reason); 12] = [
    (Ask::Open, failed(Query::DiskNumber)),
    (Ask::Number, failed(Query::DiskNumber)),
    (Ask::Description, failed(Query::BusType)),
    (Ask::Geometry, failed(Query::Size)),
    (Ask::Size, failed(Query::Size)),
    (Ask::SectorSize, failed(Query::SectorSize)),
    (Ask::Guid, failed(Query::DiskGuid)),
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
    let other_source = restore().with_source(NUMBER + 1);
    assert_eq!(decide(3, other_source).unwrap().number(), NUMBER);

    let error = decide(NUMBER, restore()).unwrap_err();
    assert_eq!(reason_of(error), Reason::Protected(Place::Repository));
    let error = decide(3, restore().with_source(NUMBER)).unwrap_err();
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
        .map(|(ask, reason)| (vec![(ask, long)], reason))
        .to_vec();
    cases.push((vec![(Ask::Ledger, long)], Reason::NotInLedger));
    cases.push((
        vec![(Ask::Number, half), (Ask::Size, half)],
        failed(Query::Size),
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
