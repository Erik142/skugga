//! Backing up a disk through a snapshot of its volume (vss-backup FR-01, FR-10, FR-15, FR-22,
//! FR-23).

#[path = "support/backup_content.rs"]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/fake_disk.rs"]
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

use std::num::NonZeroUsize;
use std::sync::Arc;

use backup_content::{StoredStream, read_streams};
use backup_run::new_repository;
use fake_disk::{Answers, Event, FAILURE, FakeDisk, FakeSnapshots};
use images::{Image, SECTOR};
use ntfs_image::bit;
use ntfs_partition::{Content, NtfsPartition};
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, DiskBackup, DiskBackupOptions, DiskDescription, SnapshotStage, SystemClock, Volume,
};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_format::manifest::{
    Consistency, ExtentRole, ManifestContent, SourceKind, StreamContent,
};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::session::SessionOptions;

const CHUNK: usize = 64 << 10;
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
const VOLUME: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 200,
    tail: SECTOR,
    flags: 0,
};
const STAGES: [SnapshotStage; 11] = [
    SnapshotStage::Initialize,
    SnapshotStage::GatherMetadata,
    SnapshotStage::StartSet,
    SnapshotStage::AddVolumes,
    SnapshotStage::Prepare,
    SnapshotStage::WriterStatus,
    SnapshotStage::Create,
    SnapshotStage::WriterStatus,
    SnapshotStage::Open,
    SnapshotStage::StillExists,
    SnapshotStage::Complete,
];

/// A disk with an empty reserved partition and one data volume, of which no byte is as in the
/// snapshot.
struct Fixture {
    disk: FakeDisk,
    snapshots: FakeSnapshots,
    content: Content,
}

impl Fixture {
    fn new() -> Self {
        // Every third cluster is used, and the last ones are not.
        let mut bitmap = vec![0b0100_1001; 20];
        bitmap.resize(25, 0);
        let content = VOLUME.build(bitmap, &[]);
        let live = content.bytes.iter().map(|byte| !byte).collect();
        let image = Image::with_types(
            SECTOR,
            &[(RESERVED, vec![0; 8 * SECTOR]), (BASIC_DATA, live)],
        );
        let volume = Volume {
            name: "volume 1".into(),
            offset: image.partitions[1].start as u64,
            len: content.bytes.len() as u64,
            is_ntfs: true,
            bitlocker: BitLocker::Off,
        };
        let snapshots = FakeSnapshots {
            contents: vec![(volume.name.clone(), Arc::new(content.bytes.clone()))],
            answers: vec![(volume.name.clone(), Answers::of(&VOLUME, &content))],
            ..FakeSnapshots::default()
        };
        let description = DiskDescription {
            size: image.bytes.len() as u64,
            logical_sector_size: 512,
            physical_sector_size: 4096,
            model: "Fake NVMe 1".into(),
            computer_name: "WORKSTATION".into(),
            is_online: true,
            volumes: vec![volume],
        };
        let disk = FakeDisk {
            bytes: image.bytes,
            description,
            holds_repository: false,
        };
        Self {
            disk,
            snapshots,
            content,
        }
    }

    fn run(&self, repository: &Repository, label: &str) -> Result<Report, Error> {
        let backup = DiskBackup {
            disk: &self.disk,
            snapshots: &self.snapshots,
            repository,
            options: &DiskBackupOptions {
                label: label.into(),
                ..DiskBackupOptions::default()
            },
            control: &Control {
                progress: &|_: Progress| {},
                cancel: &CancelToken::default(),
            },
            notice: &|_| {},
            clock: &SystemClock,
        };
        backup.run(NonZeroUsize::new(2).unwrap())
    }
}

fn manifest(repository: &Repository, report: &Report) -> ManifestContent {
    let manifest = repository.manifest(&report.backup_id).unwrap();
    manifest.content().clone()
}

#[test]
fn fake_disk_with_one_volume_is_backed_up() {
    let fixture = Fixture::new();
    let (_directory, repository) = new_repository(CHUNK);

    let report = fixture.run(&repository, "").unwrap();

    let stored = manifest(&repository, &report);
    assert_eq!(stored.info.source, SourceKind::Disk);
    assert_eq!(stored.info.host, "WORKSTATION");
    assert_eq!(stored.info.label, "Fake NVMe 1");
    assert_eq!(stored.disk.logical_sector_size, 512);
    assert_eq!(stored.disk.physical_sector_size, 4096);
    let roles: Vec<_> = stored.raw_extents.iter().map(|it| it.role).collect();
    assert_eq!(roles, [ExtentRole::Primary, ExtentRole::Backup]);
    for extent in &stored.raw_extents {
        let on_disk = &fixture.disk.bytes[extent.offset as usize..][..extent.bytes.len()];
        assert!(extent.bytes == on_disk, "{:?}", extent.role);
    }

    let streams = read_streams(&repository, &report.backup_id);
    let [reserved, volume] = &streams[..] else {
        panic!("{} streams", streams.len());
    };
    assert_eq!(reserved.stream.content, StreamContent::NotStored);
    assert_eq!(reserved.stream.consistency, Consistency::NotApplicable);
    assert_eq!(volume.stream.consistency, Consistency::Vss);
    assert_holds(volume, &fixture.content);
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);

    let report = fixture.run(&repository, "my disk").unwrap();
    assert_eq!(manifest(&repository, &report).info.label, "my disk");
    // The same snapshot content is not stored again.
    assert_eq!(report.new_chunks, 0);
}

/// Only the used clusters are stored, each with the content of the snapshot.
fn assert_holds(volume: &StoredStream, content: &Content) {
    assert_eq!(volume.stream.content, StreamContent::UsedUnits);
    let mut expected = content.bytes.clone();
    let clusters = expected.chunks_mut(VOLUME.cluster_size);
    for (index, (cluster, &is_used)) in clusters.zip(&content.used).enumerate() {
        assert_eq!(bit(&volume.used, index), is_used, "cluster {index}");
        if !is_used {
            cluster.fill(0);
        }
    }
    assert!(volume.bytes == expected);
}

#[test]
fn snapshot_is_released_before_the_call_returns() {
    let released = Event::Released { open_devices: 0 };
    let (_directory, repository) = new_repository(CHUNK);

    let fixture = Fixture::new();
    fixture.run(&repository, "").unwrap();
    let mut expected: Vec<_> = STAGES.into_iter().map(Event::Step).collect();
    expected.push(released.clone());
    assert_eq!(fixture.snapshots.events(), expected);

    let (_directory, repository) = new_repository(CHUNK);
    for stage in STAGES {
        // The step of a stage fails the first time.
        let index = STAGES.iter().position(|it| *it == stage).unwrap();
        let mut fixture = Fixture::new();
        fixture.snapshots.fails_at = Some(stage);
        let result = fixture.run(&repository, "");
        assert!(
            matches!(&result, Err(Error::Snapshot { stage: failed, code })
                if *failed == stage && *code == FAILURE),
            "{stage:?}: {result:?}"
        );
        // No step follows the one that failed.
        let mut expected = expected[..=index].to_vec();
        expected.push(released.clone());
        assert_eq!(fixture.snapshots.events(), expected);
    }

    // A read that fails when the volume is planned, and one of its content.
    for start in [0, VOLUME.len() as u64 - 1] {
        let mut fixture = Fixture::new();
        fixture.snapshots.unreadable_from = Some(start);
        let result = fixture.run(&repository, "");
        assert!(matches!(result, Err(Error::Source { .. })), "{result:?}");
        assert_eq!(fixture.snapshots.events().last(), Some(&released));
    }

    let session = repository.start_session(&SessionOptions::default());
    let fixture = Fixture::new();
    let result = fixture.run(&repository, "");
    assert!(matches!(result, Err(Error::Locked)), "{result:?}");
    assert_eq!(fixture.snapshots.events().last(), Some(&released));
    drop(session);

    let list = repository.backups().unwrap();
    assert!(list.valid.is_empty() && list.damaged.is_empty());
}

#[test]
fn refused_disk_takes_no_snapshot() {
    let (_directory, repository) = new_repository(CHUNK);

    // The volume is not where the partition is, so its snapshot would hold something else.
    let mut fixture = Fixture::new();
    fixture.disk.description.volumes[0].offset += SECTOR as u64;
    let result = fixture.run(&repository, "");
    assert!(
        matches!(
            result,
            Err(Error::UnsupportedPartition { partition: 2, .. })
        ),
        "{result:?}"
    );
    assert_eq!(fixture.snapshots.events(), []);

    let mut fixture = Fixture::new();
    fixture.disk.holds_repository = true;
    let result = fixture.run(&repository, "");
    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
    assert_eq!(fixture.snapshots.events(), []);

    let fixture = Fixture::new();
    let result = fixture.run(&repository, &"x".repeat(1025));
    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
    assert_eq!(fixture.snapshots.events(), []);
}
