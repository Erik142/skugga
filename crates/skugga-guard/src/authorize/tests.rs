use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use skugga_os::{BackingImage, DiskDescription, DiskGeometry};
use tempfile::TempDir;

use super::*;
use crate::ledger::{Entry, FileIdentity};
use crate::refused::Place;

const NUMBER: u32 = 7;
/// As in write-guard NFR-02.
const LIMIT: Duration = Duration::from_secs(5);

/// What the disk is asked. The order is that of the questions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Open,
    Number,
    Description,
    Geometry,
    Size,
    SectorSize,
    Guid,
    BackingImages,
    Ledger,
}

#[derive(Debug, Clone, Copy)]
enum Trouble {
    Fails(ErrorKind),
    Takes(Duration),
}

/// An attached image that is in the ledger, except for what `troubles` says.
struct Fake {
    troubles: Vec<(Ask, Trouble)>,
    images: Vec<BackingImage>,
    ledger: Vec<Entry>,
}

impl Fake {
    fn answer<T>(&self, ask: Ask, answer: T) -> io::Result<T> {
        let trouble = self.troubles.iter().find(|(it, _)| *it == ask);
        match trouble {
            None => Ok(answer),
            Some((_, Trouble::Fails(kind))) => Err((*kind).into()),
            Some((_, Trouble::Takes(time))) => {
                thread::sleep(*time);
                Ok(answer)
            }
        }
    }
}

impl Disk for Fake {
    fn number(&self) -> io::Result<u32> {
        self.answer(Ask::Number, NUMBER)
    }

    fn description(&self) -> io::Result<DiskDescription> {
        let description = DiskDescription {
            bus_type: 15,
            serial_number: None,
            model: Some("Virtual Disk    ".to_owned()),
        };
        self.answer(Ask::Description, description)
    }

    fn geometry(&self) -> io::Result<DiskGeometry> {
        let geometry = DiskGeometry {
            size: 1 << 26,
            sector_size: 512,
        };
        self.answer(Ask::Geometry, geometry)
    }

    fn size(&self) -> io::Result<u64> {
        self.answer(Ask::Size, 1 << 26)
    }

    fn sector_size(&self) -> io::Result<u32> {
        self.answer(Ask::SectorSize, 512)
    }

    fn guid(&self) -> io::Result<Option<[u8; 16]>> {
        self.answer(Ask::Guid, None)
    }

    fn backing_images(&self) -> io::Result<Vec<BackingImage>> {
        self.answer(Ask::BackingImages, self.images.clone())
    }

    fn ledger(&self) -> Vec<Entry> {
        self.answer(Ask::Ledger, self.ledger.clone()).unwrap()
    }
}

/// The folder of the images, which are real files.
struct Images(TempDir);

impl Images {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a.vhdx"), "image").unwrap();
        Self(folder)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn disk(&self, troubles: &[(Ask, Trouble)]) -> Fake {
        let path = self.path("a.vhdx");
        let identity = FileIdentity::of(&path).unwrap().unwrap();
        Fake {
            troubles: troubles.to_vec(),
            images: vec![BackingImage {
                path: path.clone(),
                ancestors: 0,
            }],
            ledger: vec![Entry { path, identity }],
        }
    }
}

fn request(disk: Fake) -> Error {
    let open = move || disk.answer(Ask::Open, ()).map(|()| disk);
    authorize_opened(NUMBER, open).unwrap_err()
}

/// The condition that the disk was refused for.
fn reason(disk: Fake) -> Reason {
    match request(disk) {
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

/// What is refused if this question has no answer.
const REFUSALS: [(Ask, Reason); 8] = [
    (Ask::Open, failed(Query::DiskNumber)),
    (Ask::Number, failed(Query::DiskNumber)),
    (Ask::Description, failed(Query::BusType)),
    (Ask::Geometry, failed(Query::Size)),
    (Ask::Size, failed(Query::Size)),
    (Ask::SectorSize, failed(Query::SectorSize)),
    (Ask::Guid, failed(Query::DiskGuid)),
    (Ask::BackingImages, failed(Query::BackingFile)),
];

/// Holds until the places are found out, and shows that every other condition is met.
const NO_PLACES: Reason = Reason::PlaceUnknown {
    place: Place::Windows,
    why: NoAnswer::Missing,
};

#[test]
fn disk_of_the_ledger_is_refused_as_long_as_the_places_are_unknown() {
    let images = Images::new();
    assert_eq!(reason(images.disk(&[])), NO_PLACES);
}

#[test]
fn disk_that_does_not_exist_is_an_invalid_argument() {
    let trouble = Trouble::Fails(ErrorKind::NotFound);
    let error = request(Images::new().disk(&[(Ask::Open, trouble)]));
    let is_expected = matches!(error, Error::InvalidArgument { disk: NUMBER });
    assert!(is_expected, "{error:?}");
}

#[test]
fn refused_access_names_administrator_rights() {
    let trouble = Trouble::Fails(ErrorKind::PermissionDenied);
    let error = request(Images::new().disk(&[(Ask::Open, trouble)]));
    let is_expected = matches!(error, Error::Target { disk: NUMBER, .. });
    assert!(is_expected, "{error:?}");
    assert!(error.to_string().contains("administrator rights"));
}

#[test]
fn query_that_fails_is_named() {
    let images = Images::new();
    for (ask, expected) in REFUSALS {
        let disk = images.disk(&[(ask, Trouble::Fails(ErrorKind::Other))]);
        assert_eq!(reason(disk), expected, "{ask:?}");
    }
    // Only opening tells whether the disk exists and may be used.
    for kind in [ErrorKind::NotFound, ErrorKind::PermissionDenied] {
        let disk = images.disk(&[(Ask::Number, Trouble::Fails(kind))]);
        assert_eq!(reason(disk), failed(Query::DiskNumber), "{kind}");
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
            scope.spawn(move || assert_refused_in_time(disk, *expected));
        }
    });
}

fn assert_refused_in_time(disk: Fake, expected: Reason) {
    let troubles = format!("{:?}", disk.troubles);
    let started = Instant::now();
    assert_eq!(reason(disk), expected, "{troubles}");
    let time = started.elapsed();
    let limits = LIMIT..LIMIT * 3 / 2;
    assert!(limits.contains(&time), "{troubles}: {time:?}");
}
