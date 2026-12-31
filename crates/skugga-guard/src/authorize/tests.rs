use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use skugga_os::{BackingImage, DiskDescription, DiskGeometry};
use tempfile::TempDir;

use super::*;
use crate::ledger::{Entry, FileIdentity};
use crate::places::VolumeName;
use crate::refused::Place;
use crate::repository::RepositoryPlace;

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
    Windows,
    Boot,
    PageFiles,
    Repository,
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
    fn answer<T>(&self, ask: Ask, value: T) -> io::Result<T> {
        answer(&self.troubles, ask, value)
    }
}

fn answer<T>(troubles: &[(Ask, Trouble)], ask: Ask, value: T) -> io::Result<T> {
    let trouble = troubles.iter().find(|(it, _)| *it == ask);
    match trouble {
        None => Ok(value),
        Some((_, Trouble::Fails(kind))) => Err((*kind).into()),
        Some((_, Trouble::Takes(time))) => {
            thread::sleep(*time);
            Ok(value)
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

/// The computer with the disk. Each place is on a disk of its own.
struct FakeComputer {
    troubles: Vec<(Ask, Trouble)>,
    disks: [(Ask, &'static str, u32); 4],
}

impl FakeComputer {
    fn new(troubles: &[(Ask, Trouble)]) -> Self {
        Self {
            troubles: troubles.to_vec(),
            disks: [
                (Ask::Windows, r"C:\Windows", 0),
                (Ask::Boot, r"S:\", 1),
                (Ask::PageFiles, r"D:\pagefile.sys", 2),
                (Ask::Repository, r"E:\repository", 3),
            ],
        }
    }

    fn name(&self, ask: Ask) -> io::Result<String> {
        let (_, name, _) = self.disks.iter().find(|(it, ..)| *it == ask).unwrap();
        answer(&self.troubles, ask, (*name).to_owned())
    }
}

impl Computer for FakeComputer {
    fn windows_folder(&self) -> io::Result<String> {
        self.name(Ask::Windows)
    }

    fn system_partition(&self) -> io::Result<String> {
        self.name(Ask::Boot)
    }

    fn page_files(&self) -> io::Result<Vec<String>> {
        self.name(Ask::PageFiles).map(|file| vec![file])
    }

    fn disks_of(&self, volume: &VolumeName) -> io::Result<Vec<u32>> {
        let is_there = |name: &str| *volume == VolumeName::Below(name.to_owned());
        let place = self.disks.iter().find(|(_, name, _)| is_there(name));
        Ok(vec![place.unwrap().2])
    }

    fn backing_images(&self, _: u32) -> io::Result<Vec<BackingImage>> {
        Ok(Vec::new())
    }

    fn final_path(&self, folder: &Path) -> io::Result<String> {
        assert_eq!(folder, Path::new("repository"));
        self.name(Ask::Repository)
    }

    fn shared_folder(&self, _: &str) -> io::Result<Option<String>> {
        unreachable!("the repository is on no server")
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

/// As for a change that has no repository and no source.
fn decide_without_others(disk: Fake, computer: FakeComputer) -> Result<Grant, Error> {
    decide_for(disk, computer, None)
}

fn decide_for(
    disk: Fake,
    computer: FakeComputer,
    operation: Option<&Operation>,
) -> Result<Grant, Error> {
    let open = move || disk.answer(Ask::Open, ()).map(|()| disk);
    decide_about(NUMBER, open, computer, operation)
}

fn restore() -> Operation {
    Operation::new(RepositoryPlace {
        path: "repository".into(),
        id: [0; 16],
        read_id: |_| Ok(None),
    })
}

fn request(disk: Fake) -> Error {
    let computer = FakeComputer::new(&disk.troubles);
    decide_for(disk, computer, Some(&restore())).unwrap_err()
}

/// The condition that the disk was refused for.
fn reason(disk: Fake) -> Reason {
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
    let grant = decide_without_others(images.disk(&[]), FakeComputer::new(&[])).unwrap();
    assert_eq!(grant.disk(), NUMBER);
}

#[test]
fn disk_with_a_part_of_windows_is_protected() {
    let images = Images::new();
    let places = [Place::Windows, Place::Boot, Place::PageFile];
    for (at, place) in places.into_iter().enumerate() {
        let mut computer = FakeComputer::new(&[]);
        computer.disks[at].2 = NUMBER;
        let error = decide_without_others(images.disk(&[]), computer).unwrap_err();
        assert_eq!(reason_of(error), Reason::Protected(place));
    }
}

#[test]
fn disk_with_the_repository_or_the_source_is_protected() {
    let images = Images::new();
    let decide = |repository, operation: Operation| {
        let mut computer = FakeComputer::new(&[]);
        computer.disks[3].2 = repository;
        decide_for(images.disk(&[]), computer, Some(&operation))
    };
    assert_eq!(decide(3, restore()).unwrap().disk(), NUMBER);
    let other_source = restore().with_source(NUMBER + 1);
    assert_eq!(decide(3, other_source).unwrap().disk(), NUMBER);

    let error = decide(NUMBER, restore()).unwrap_err();
    assert_eq!(reason_of(error), Reason::Protected(Place::Repository));
    let error = decide(3, restore().with_source(NUMBER)).unwrap_err();
    assert_eq!(reason_of(error), Reason::Protected(Place::Source));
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
