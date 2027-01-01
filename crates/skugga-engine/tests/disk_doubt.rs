//! Used clusters of a volume as Windows states them for its snapshot (vss-backup FR-15 to FR-18,
//! BR-04).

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

use std::io;
use std::num::NonZeroUsize;
use std::sync::Arc;

use backup_content::{StoredStream, read_streams};
use backup_run::new_repository;
use fake_disk::{Answers, Event, FakeDisk, FakeSnapshots};
use images::{Image, SECTOR};
use ntfs_image::bit;
use ntfs_partition::NtfsPartition;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, BitmapPiece, DiskBackup, DiskBackupOptions, DiskDescription, SnapshotStage,
    SystemClock, Volume,
};
use skugga_engine::progress::Progress;
use skugga_engine::report::{Report, Warning};
use skugga_format::manifest::{FileSystem, StreamContent};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;

const CHUNK: usize = 64 << 10;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
/// How many clusters Windows is asked about at once.
const PIECE: usize = 32_768;

/// The first record of `$MFT` has clusters 1 and 2, and `$Bitmap` has 15 to 17. After the last
/// cluster are 2 bits of the bitmap and 5 sectors of the partition.
const VOLUME: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 512,
    clusters: 8198,
    tail: 5 * SECTOR,
    flags: 0,
};
const MFT: usize = 512;
const RECORD_LEN: usize = 1024;

struct Fixture {
    disk: FakeDisk,
    snapshots: FakeSnapshots,
}

impl Fixture {
    /// Every third cluster is used, and the last ones are not.
    fn new(partition: &NtfsPartition) -> Self {
        let mut bitmap = vec![0b0100_1001; partition.clusters / 8 - 1];
        bitmap.resize(partition.clusters.div_ceil(8), 0);
        let content = partition.build(bitmap, &[]);
        let live = content.bytes.iter().map(|byte| !byte).collect();
        let image = Image::with_types(SECTOR, &[(BASIC_DATA, live)]);
        let volume = Volume {
            name: "volume 1".into(),
            offset: image.partitions[0].start as u64,
            len: content.bytes.len() as u64,
            is_ntfs: true,
            bitlocker: BitLocker::Off,
        };
        let answers = Answers::of(partition, &content);
        let snapshots = FakeSnapshots {
            answers: vec![(volume.name.clone(), answers)],
            contents: vec![(volume.name.clone(), Arc::new(content.bytes))],
            ..FakeSnapshots::default()
        };
        let description = DiskDescription {
            size: image.bytes.len() as u64,
            logical_sector_size: 512,
            physical_sector_size: 512,
            model: "Fake".into(),
            computer_name: "PC".into(),
            is_online: true,
            volumes: vec![volume],
        };
        let disk = FakeDisk {
            bytes: image.bytes,
            description,
            holds_repository: false,
        };
        Self { disk, snapshots }
    }

    fn answers(&mut self) -> &mut Answers {
        &mut self.snapshots.answers[0].1
    }

    fn content(&mut self) -> &mut Vec<u8> {
        Arc::make_mut(&mut self.snapshots.contents[0].1)
    }

    fn run(&self, repository: &Repository) -> Result<Report, Error> {
        let backup = DiskBackup {
            disk: &self.disk,
            snapshots: &self.snapshots,
            repository,
            options: &DiskBackupOptions::default(),
            control: &Control {
                progress: &|_: Progress| {},
                cancel: &CancelToken::default(),
            },
            notice: &|_| {},
            clock: &SystemClock,
        };
        backup.run(NonZeroUsize::new(2).unwrap())
    }

    /// The report, and what the backup has of the volume.
    fn back_up(&self) -> (Report, StoredStream) {
        let (_directory, repository) = new_repository(CHUNK);
        let report = self.run(&repository).unwrap();
        let mut streams = read_streams(&repository, &report.backup_id);
        (report, streams.pop().unwrap())
    }

    /// The backup fails with this error of the source, and leaves nothing behind.
    fn assert_source_error(&self, expected: io::ErrorKind, what: &str) {
        let (_directory, repository) = new_repository(CHUNK);
        let result = self.run(&repository);
        assert!(
            matches!(&result, Err(Error::Source { source, .. }) if source.kind() == expected),
            "{what}: {result:?}"
        );
        let list = repository.backups().unwrap();
        assert!(list.valid.is_empty() && list.damaged.is_empty(), "{what}");
        let events = self.snapshots.events();
        assert!(!events.contains(&Event::Step(SnapshotStage::Complete)));
        assert_eq!(events.last(), Some(&Event::Released { open_devices: 0 }));
    }
}

fn free(fixture: &mut Fixture, cluster: usize) {
    let byte = &mut fixture.answers().bitmap[cluster / 8];
    let mask = 1 << (cluster % 8);
    assert!(*byte & mask != 0, "cluster {cluster} is free already");
    *byte &= !mask;
}

/// What makes the allocation data doubtful, and a part of the reason.
type Doubt = (&'static str, fn(&mut Fixture), &'static str);

const DOUBTS: [Doubt; 16] = [
    (
        "dirty flag",
        |it| it.answers().state.as_mut().unwrap().is_dirty = true,
        "marked as dirty",
    ),
    (
        "larger clusters",
        |it| it.answers().state.as_mut().unwrap().cluster_size = 1024,
        "cluster size",
    ),
    (
        "smaller clusters",
        |it| it.answers().state.as_mut().unwrap().cluster_size = 256,
        "cluster size",
    ),
    (
        "one cluster more",
        |it| it.answers().state.as_mut().unwrap().cluster_count += 1,
        "number of clusters",
    ),
    (
        "one cluster less",
        |it| it.answers().state.as_mut().unwrap().cluster_count -= 1,
        "number of clusters",
    ),
    (
        "boot sector free",
        |it| free(it, 0),
        "boot sector as unused",
    ),
    ("first record free", |it| free(it, 1), "$MFT as unused"),
    (
        "end of first record free",
        |it| free(it, 2),
        "$MFT as unused",
    ),
    ("bitmap start free", |it| free(it, 15), "itself as unused"),
    ("bitmap middle free", |it| free(it, 16), "itself as unused"),
    ("bitmap end free", |it| free(it, 17), "itself as unused"),
    // The clusters of the bitmap cannot be found.
    (
        "damaged $MFT",
        |it| it.content()[MFT] = b'B',
        "no signature",
    ),
    (
        "damaged $Bitmap record",
        |it| it.content()[MFT + 6 * RECORD_LEN] = b'B',
        "no signature",
    ),
    (
        "impossible boot sector",
        |it| it.content()[13] = 3,
        "cluster size",
    ),
    (
        "sectors of another size",
        |it| {
            it.content()[11..14].copy_from_slice(&[0, 16, 1]);
            // File records of 4096 bytes.
            it.content()[64] = 0xF4;
        },
        "sector size of the disk",
    ),
    (
        "no NTFS boot sector",
        |it| it.content()[3] = b'X',
        "no valid NTFS boot sector",
    ),
];

#[test]
fn doubtful_allocation_means_all_used() {
    for (case, change, expected) in DOUBTS {
        let mut fixture = Fixture::new(&VOLUME);
        change(&mut fixture);
        let (report, stored) = fixture.back_up();
        assert_eq!(stored.stream.content, StreamContent::AllSectors, "{case}");
        assert!(stored.bytes == *fixture.content(), "{case}");
        assert_eq!(report.used_bytes, VOLUME.len() as u64, "{case}");
        assert!(
            matches!(&report.warnings[..],
                [Warning::AllSectorsStored { partition: 1, reason }] if reason.contains(expected)),
            "{case}: {:?}",
            report.warnings
        );
    }
}

/// `$Bitmap` and `$LogFile` in the snapshot are as a running system leaves them: the first is
/// behind and the second is in use.
#[test]
fn used_clusters_are_those_that_windows_states() {
    let mut fixture = Fixture::new(&VOLUME);
    let metadata = VOLUME.metadata();
    let start = VOLUME.bitmap().start * VOLUME.cluster_size;
    fixture.content()[start..metadata.end * VOLUME.cluster_size].fill(0x5A);
    // The last cluster is used, and the bits after it say nothing.
    let last = fixture.answers().bitmap.last_mut().unwrap();
    *last = 0b0010_0000;

    let (report, stored) = fixture.back_up();

    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(stored.stream.content, StreamContent::UsedUnits);
    assert_eq!(stored.stream.file_system, FileSystem::Ntfs);
    assert_ne!(stored.stream.volume_serial, 0);
    let mut expected = fixture.content().clone();
    let bitmap = &fixture.answers().bitmap;
    let mut used_bytes = 0;
    for (index, unit) in expected.chunks_mut(VOLUME.cluster_size).enumerate() {
        let is_used = index >= VOLUME.clusters || bit(bitmap, index);
        assert_eq!(bit(&stored.used, index), is_used, "cluster {index}");
        match is_used {
            true => used_bytes += unit.len() as u64,
            false => unit.fill(0),
        }
    }
    assert!(stored.bytes == expected);
    assert_eq!(report.used_bytes, used_bytes);
}

/// Everything after the last whole cluster is stored (FR-16), wherever the volume ends in a
/// piece of the bitmap.
#[test]
fn everything_after_the_last_cluster_is_stored() {
    for (clusters, tail) in [
        (PIECE - 1, SECTOR),
        (PIECE, SECTOR),
        (PIECE, 9 * SECTOR),
        (PIECE + 1, 2 * SECTOR),
        (PIECE + 8, 8 * SECTOR),
    ] {
        let partition = NtfsPartition {
            clusters,
            tail,
            ..VOLUME
        };
        let mut fixture = Fixture::new(&partition);
        let (report, stored) = fixture.back_up();
        let case = format!("{clusters} clusters and {tail} bytes");
        assert!(report.warnings.is_empty(), "{case}: {:?}", report.warnings);
        let end = clusters * partition.cluster_size;
        assert!(stored.bytes[end..] == fixture.content()[end..], "{case}");
        // The volume itself ends with free clusters.
        assert!(!bit(&stored.used, clusters - 1), "{case}");
        for unit in clusters..clusters + tail / SECTOR {
            assert!(bit(&stored.used, unit), "{case}: {unit}");
        }
    }
}

/// Large enough for two pieces of the bitmap.
const LARGE: NtfsPartition = NtfsPartition {
    clusters: PIECE + 100,
    ..VOLUME
};

#[test]
fn failed_bitmap_query_is_an_error() {
    let mut fixture = Fixture::new(&LARGE);
    fixture.answers().alter = Arc::new(|piece| match piece.first_cluster {
        0 => Ok(()),
        _ => Err(io::ErrorKind::TimedOut.into()),
    });
    fixture.assert_source_error(io::ErrorKind::TimedOut, "second piece");

    fixture.answers().alter = Arc::new(|_| Err(io::ErrorKind::TimedOut.into()));
    fixture.assert_source_error(io::ErrorKind::TimedOut, "first piece");

    let mut fixture = Fixture::new(&VOLUME);
    fixture.answers().state = None;
    fixture.assert_source_error(io::ErrorKind::TimedOut, "state of the volume");

    // Damage would be doubt, but a failed read is not.
    let mut fixture = Fixture::new(&VOLUME);
    let record = MFT + 6 * RECORD_LEN;
    fixture.snapshots.unreadable_from = Some(record as u64 + 1);
    fixture.assert_source_error(io::ErrorKind::TimedOut, "record of the bitmap");
}

#[test]
fn answer_that_does_not_fit_the_request_is_an_error() {
    type Change = (&'static str, fn(&mut BitmapPiece));
    const CHANGES: [Change; 8] = [
        ("short", |piece| {
            piece.bits.pop();
        }),
        ("empty", |piece| piece.bits.clear()),
        ("oversized", |piece| piece.bits.push(0xFF)),
        ("shifted by a cluster", |piece| piece.first_cluster += 1),
        ("shifted by a byte", |piece| piece.first_cluster += 8),
        ("shifted by a piece", |piece| {
            piece.first_cluster ^= PIECE as u64;
        }),
        ("one cluster more", |piece| piece.clusters_left += 1),
        ("one cluster less", |piece| piece.clusters_left -= 1),
    ];
    let mut fixture = Fixture::new(&LARGE);
    let both = |(case, change)| [(case, change, false), (case, change, true)];
    for (case, change, is_second) in CHANGES.into_iter().flat_map(both) {
        fixture.answers().alter = Arc::new(move |piece| {
            let is_meant = (piece.first_cluster != 0) == is_second;
            is_meant.then(|| change(piece));
            Ok(())
        });
        let what = format!("{case}, second piece: {is_second}");
        fixture.assert_source_error(io::ErrorKind::InvalidData, &what);
    }
}
