//! What is decided about each partition of a disk (vss-backup FR-03, FR-04, FR-20, BR-01, BR-05).

#[path = "support/backup_content.rs"]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/fake_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_disk;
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
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_volume;

use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::sync::Arc;

use backup_content::read_streams;
use backup_run::new_repository;
use fake_disk::{Answers, Event, FakeDisk, FakeSnapshots};
use images::{Image, SECTOR, noise};
use ntfs_partition::NtfsPartition;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, DiskBackup, DiskBackupOptions, DiskDescription, DiskPartition, SnapshotStage,
    SystemClock, Volume, partitions,
};
use skugga_engine::progress::Progress;
use skugga_engine::report::{Report, Warning};
use skugga_format::manifest::{Consistency, Encryption, FileSystem, StreamContent};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;

const CHUNK: usize = 64 << 10;
const VOLUME: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 200,
    tail: SECTOR,
    flags: 0,
};
const LEN: usize = VOLUME.len();

type Type = [u8; 16];

const BASIC_DATA: Type = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const RESERVED: Type = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
const EFI: Type = *b"\x28\x73\x2A\xC1\x1F\xF8\xD2\x11\xBA\x4B\x00\xA0\xC9\x3E\xC9\x3B";
const RECOVERY: Type = *b"\xA4\xBB\x94\xDE\xD1\x06\x40\x4D\xA1\x6A\xBF\xD5\x01\x79\xD6\xAC";
const LDM_METADATA: Type = *b"\xAA\xC8\x08\x58\x8F\x7E\xE0\x42\x85\xD2\xE1\xE9\x04\x34\xCF\xB3";
const LDM_DATA: Type = *b"\xA0\x60\x9B\xAF\x31\x14\x62\x4F\xBC\x68\x33\x11\x71\x4A\x69\xAD";
const STORAGE_POOL: Type = *b"\x8F\xAF\x5C\xE7\x80\xF6\xEE\x4C\xAF\xA3\xB0\x01\xE5\x6E\xFC\x2D";

/// A partition of the fake disk, and what Windows says about its volume, if it has one.
#[derive(Clone, Copy)]
struct Part {
    type_guid: Type,
    volume: Option<(bool, BitLocker)>,
}

const NTFS: Part = data(true, BitLocker::Off);
const MSR: Part = Part {
    type_guid: RESERVED,
    volume: None,
};

const fn data(is_ntfs: bool, bitlocker: BitLocker) -> Part {
    Part {
        type_guid: BASIC_DATA,
        volume: Some((is_ntfs, bitlocker)),
    }
}

struct Fixture {
    disk: FakeDisk,
    snapshots: FakeSnapshots,
    exclude: Vec<u32>,
}

impl Fixture {
    /// Every volume has a snapshot of its own length with an NTFS volume in it.
    fn new(parts: &[Part]) -> Self {
        let content = VOLUME.build(vec![0xFF; 25], &[]);
        let answers = Answers::of(&VOLUME, &content);
        let content = Arc::new(content.bytes);
        let contents: Vec<_> = (0..)
            .zip(parts)
            .map(|(seed, part)| (part.type_guid, noise(seed, LEN)))
            .collect();
        let image = Image::with_types(SECTOR, &contents);
        let volumes = volumes(parts, &image);
        let snapshot = |volume: &Volume| (volume.name.clone(), Arc::clone(&content));
        let answer = |volume: &Volume| (volume.name.clone(), answers.clone());
        let snapshots = FakeSnapshots {
            contents: volumes.iter().map(snapshot).collect(),
            answers: volumes.iter().map(answer).collect(),
            ..FakeSnapshots::default()
        };
        let description = DiskDescription {
            size: image.bytes.len() as u64,
            logical_sector_size: 512,
            physical_sector_size: 512,
            model: "Fake".into(),
            computer_name: "PC".into(),
            is_online: true,
            volumes,
        };
        let disk = FakeDisk {
            bytes: image.bytes,
            description,
            holds_repository: false,
        };
        Self {
            disk,
            snapshots,
            exclude: Vec::new(),
        }
    }

    fn run_noting(
        &self,
        repository: &Repository,
        notice: &dyn Fn(&Warning),
    ) -> Result<Report, Error> {
        let backup = DiskBackup {
            disk: &self.disk,
            snapshots: &self.snapshots,
            repository,
            options: &DiskBackupOptions {
                label: String::new(),
                exclude: self.exclude.clone(),
            },
            control: &Control {
                progress: &|_: Progress| {},
                cancel: &CancelToken::default(),
            },
            notice,
            clock: &SystemClock,
        };
        backup.run(NonZeroUsize::MIN)
    }

    fn run(&self, repository: &Repository) -> Result<Report, Error> {
        self.run_noting(repository, &|_| {})
    }
}

/// Those of the partitions that have one.
fn volumes(parts: &[Part], image: &Image) -> Vec<Volume> {
    let partitions = (1..).zip(parts.iter().zip(&image.partitions));
    partitions
        .filter_map(|(number, (part, range))| {
            let (is_ntfs, bitlocker) = part.volume?;
            Some(Volume {
                name: format!("volume {number}"),
                offset: range.start as u64,
                len: LEN as u64,
                is_ntfs,
                bitlocker,
            })
        })
        .collect()
}

fn assert_no_backup(repository: &Repository) {
    let list = repository.backups().unwrap();
    assert!(list.valid.is_empty() && list.damaged.is_empty());
}

#[test]
fn unsupported_partitions_are_refused() {
    let other = |type_guid| Part {
        type_guid,
        volume: Some((true, BitLocker::Off)),
    };
    let fat = data(false, BitLocker::Off);
    let without_volume = Part {
        type_guid: BASIC_DATA,
        volume: None,
    };
    let rows = [
        ("EFI", other(EFI)),
        ("Recovery", other(RECOVERY)),
        ("FAT, exFAT, ReFS or unknown file system", fat),
        ("unknown type", other([7; 16])),
        ("dynamic disk metadata", other(LDM_METADATA)),
        ("dynamic disk data", other(LDM_DATA)),
        ("storage pool", other(STORAGE_POOL)),
        ("no volume, or one over several disks", without_volume),
    ];
    let (_directory, repository) = new_repository(CHUNK);
    for (case, part) in rows {
        let fixture = Fixture::new(&[NTFS, part]);
        let error = fixture.run(&repository).unwrap_err();
        assert!(
            matches!(error, Error::UnsupportedPartition { partition: 2, .. }),
            "{case}: {error:?}"
        );
        let message = error.to_string();
        assert!(message.contains("partition 2"), "{case}: {message}");
        assert!(message.contains("--exclude"), "{case}: {message}");
        assert_eq!(fixture.snapshots.events(), [], "{case}");
    }
    assert_no_backup(&repository);
}

#[test]
fn snapshot_of_another_length_is_refused() {
    let (_directory, repository) = new_repository(CHUNK);
    for len in [LEN + SECTOR, LEN - SECTOR] {
        let mut fixture = Fixture::new(&[NTFS, NTFS]);
        fixture.snapshots.contents[1].1 = Arc::new(noise(9, len));
        let result = fixture.run(&repository);
        assert!(
            matches!(
                result,
                Err(Error::UnsupportedPartition { partition: 2, .. })
            ),
            "{len}: {result:?}"
        );
        let events = fixture.snapshots.events();
        assert_eq!(events.last(), Some(&Event::Released { open_devices: 0 }));
        assert!(!events.contains(&Event::Step(SnapshotStage::Complete)));
    }
    assert_no_backup(&repository);
}

#[test]
fn excluded_partitions_are_recorded_without_content() {
    let efi = Part {
        type_guid: EFI,
        volume: Some((false, BitLocker::Off)),
    };
    let locked = data(false, BitLocker::Locked);
    let mut fixture = Fixture::new(&[efi, NTFS, locked, MSR]);
    fixture.exclude = vec![3, 1, 3];
    let (_directory, repository) = new_repository(CHUNK);

    let report = fixture.run(&repository).unwrap();

    let excluded = |partition| Warning::PartitionExcluded { partition };
    assert_eq!(report.warnings, [excluded(1), excluded(3)]);
    let streams = read_streams(&repository, &report.backup_id);
    let stored: Vec<_> = streams.iter().map(|it| it.stream.content).collect();
    assert_eq!(stored[0], StreamContent::NotStored);
    assert_ne!(stored[1], StreamContent::NotStored);
    assert_eq!(stored[2], StreamContent::NotStored);
    for excluded in [&streams[0], &streams[2]] {
        let stream = &excluded.stream;
        assert_eq!(stream.consistency, Consistency::NotApplicable);
        assert_eq!(stream.encryption, Encryption::Unknown);
        assert_eq!(stream.file_system, FileSystem::Unknown);
        assert_eq!(stream.volume_serial, 0);
    }
}

#[test]
fn wrong_exclusions_and_unusable_disks_take_no_snapshot() {
    let (_directory, repository) = new_repository(CHUNK);
    let rows: [(&str, &[Part], &[u32]); 4] = [
        ("unknown number", &[NTFS], &[2]),
        ("number 0", &[NTFS], &[0]),
        ("all excluded", &[NTFS], &[1]),
        ("only reserved left", &[NTFS, MSR], &[1]),
    ];
    for (case, parts, exclude) in rows {
        let mut fixture = Fixture::new(parts);
        fixture.exclude = exclude.to_vec();
        let result = fixture.run(&repository);
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{case}: {result:?}"
        );
        assert_eq!(fixture.snapshots.events(), [], "{case}");
    }

    let mut offline = Fixture::new(&[NTFS]);
    offline.disk.description.is_online = false;
    let result = offline.run(&repository);
    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
    assert_eq!(offline.snapshots.events(), []);

    let mut no_gpt = Fixture::new(&[NTFS]);
    no_gpt.disk.bytes.fill(0);
    let result = no_gpt.run(&repository);
    assert!(
        matches!(result, Err(Error::Unsupported { .. })),
        "{result:?}"
    );
    assert_eq!(no_gpt.snapshots.events(), []);
    assert_no_backup(&repository);
}

#[test]
fn bitlocker_state_decides_before_the_snapshot() {
    let (_directory, repository) = new_repository(CHUNK);
    let fixture = Fixture::new(&[NTFS, data(true, BitLocker::Unlocked)]);
    let notices = RefCell::new(Vec::new());
    let report = fixture
        .run_noting(&repository, &|warning| {
            let events = fixture.snapshots.events();
            notices.borrow_mut().push((warning.clone(), events.len()));
        })
        .unwrap();
    let decrypted = Warning::StoredDecrypted { partition: 2 };
    assert_eq!(notices.into_inner(), [(decrypted.clone(), 0)]);
    assert_eq!(report.warnings, [decrypted]);
    let streams = read_streams(&repository, &report.backup_id);
    let encryption: Vec<_> = streams.iter().map(|it| it.stream.encryption).collect();
    assert_eq!(encryption, [Encryption::None, Encryption::BitLocker]);

    let (_directory, repository) = new_repository(CHUNK);
    for state in [BitLocker::Locked, BitLocker::Converting] {
        for is_ntfs in [false, true] {
            let mut fixture = Fixture::new(&[NTFS, data(is_ntfs, state)]);
            let result = fixture.run(&repository);
            assert!(
                matches!(result, Err(Error::EncryptedVolume { partition: 2 })),
                "{state:?}: {result:?}"
            );
            assert_eq!(fixture.snapshots.events(), [], "{state:?}");
            assert_no_backup(&repository);

            fixture.exclude = vec![2];
            let (_directory, other) = new_repository(CHUNK);
            fixture.run(&other).unwrap();
        }
    }
}

/// A backup decides by the same numbers and places.
#[test]
fn partitions_are_listed_with_their_volumes() {
    let parts = [MSR, NTFS, data(false, BitLocker::Locked)];
    let mut disk = Fixture::new(&parts).disk;
    // One sector shorter than its partition, like a volume that Windows has shrunk.
    disk.description.volumes[1].len -= 512;

    let listed = partitions(&disk, &disk.description).unwrap();

    let numbers: Vec<_> = listed.iter().map(|it| (it.number, it.len)).collect();
    assert_eq!(numbers, [1, 2, 3].map(|number| (number, LEN as u64)));
    let volumes = listed.iter().map(|it| it.volume.as_ref());
    assert!(volumes.eq([None, disk.description.volumes.first(), None]));
    let is_named = |it: &DiskPartition| it.name == format!("partition {}", it.number);
    assert!(listed.iter().all(is_named), "{listed:?}");

    disk.bytes.truncate(512);
    disk.description.size = 512;
    partitions(&disk, &disk.description).unwrap_err();
}
