//! What `list` shows of the backup of a disk: the computer, and writers that failed during the
//! snapshot (vss-backup FR-23, BR-02; format-freeze FR-02).

#[path = "../../skugga-engine/tests/support/fake_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "../../skugga-engine/tests/support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "../../skugga-engine/tests/support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "../../skugga-engine/tests/support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "../../skugga-engine/tests/support/ntfs_volume.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_volume;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::num::NonZeroUsize;
use std::sync::Arc;

use fake_disk::{Answers, FakeDisk, FakeSnapshots};
use images::{Image, SECTOR};
use ntfs_partition::NtfsPartition;
use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, DiskBackup, DiskBackupOptions, DiskDescription, FailedWriter, HResult, SystemClock,
    Volume,
};
use skugga_engine::progress::Progress;
use skugga_engine::report::{Report, Warning};
use skugga_format::manifest::{self, FailedWriters};
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use support::Workspace;

const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";
const VOLUME: NtfsPartition = NtfsPartition {
    sector_size: SECTOR,
    cluster_size: 4096,
    clusters: 200,
    tail: SECTOR,
    flags: 0,
};

/// A disk with one volume.
fn disk(computer: &str) -> (FakeDisk, FakeSnapshots) {
    let content = VOLUME.build(vec![0xff; 25], &[]);
    let image = Image::with_types(SECTOR, &[(BASIC_DATA, content.bytes.clone())]);
    let volume = Volume {
        name: "volume 1".into(),
        offset: image.partitions[0].start as u64,
        len: content.bytes.len() as u64,
        is_ntfs: true,
        bitlocker: BitLocker::Off,
    };
    let snapshots = FakeSnapshots {
        contents: vec![(volume.name.clone(), Arc::new(content.bytes.clone()))],
        answers: vec![(volume.name.clone(), Answers::of(&VOLUME, &content))],
        ..FakeSnapshots::default()
    };
    let disk = FakeDisk {
        description: DiskDescription {
            size: image.bytes.len() as u64,
            logical_sector_size: 512,
            physical_sector_size: 512,
            model: "Fake NVMe 1".into(),
            computer_name: computer.into(),
            is_online: true,
            volumes: vec![volume],
        },
        bytes: image.bytes,
        holds_repository: false,
    };
    (disk, snapshots)
}

/// Returns the size of the disk too. The writers fail each time they are asked.
fn back_up(repository: &Repository, computer: &str, failed: &[FailedWriter]) -> (Report, u64) {
    let (disk, snapshots) = disk(computer);
    *snapshots.failed_writers.lock().unwrap() = vec![failed.to_vec(); 3].into();
    let backup = DiskBackup {
        disk: &disk,
        snapshots: &snapshots,
        repository,
        options: &DiskBackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
        notice: &|_| {},
        clock: &SystemClock,
    };
    let report = backup.run(NonZeroUsize::MIN).unwrap();
    (report, disk.description.size)
}

fn recorded(repository: &Repository, report: &Report) -> Option<FailedWriters> {
    let manifest = repository.manifest(&report.backup_id).unwrap();
    manifest.content().failed_writers.clone()
}

fn expected(failed: &[FailedWriter]) -> Option<FailedWriters> {
    let writer = |it: &FailedWriter| manifest::FailedWriter {
        class_id: it.class_id,
        name: it.name.clone(),
        code: it.code.0,
    };
    FailedWriters::new(failed.iter().map(writer).collect())
}

#[test]
fn list_shows_failed_writers_and_the_computer() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let repository = Repository::open(&workspace.repo()).unwrap();
    let writer = |id| FailedWriter {
        class_id: [id; 16],
        name: format!("writer {id}\x1b[2J\n"),
        code: HResult(0x8004_23F4),
    };
    let failed: Vec<_> = (0..65).rev().map(writer).collect();

    let hostile = "PC\x1b[2J\nfake line\u{202e}";
    let escaped = "PC\\u{1b}[2J\\nfake line\\u{202e}";
    for (computer, failed, shown) in [
        ("PC-1", &[][..], "computer: PC-1".to_owned()),
        (
            "PC-1",
            &failed[..1],
            "failed writers: 1  computer: PC-1".into(),
        ),
        (
            hostile,
            &failed,
            format!("failed writers: 65  computer: {escaped}"),
        ),
        ("", &failed, "failed writers: 65".into()),
    ] {
        let (report, size) = back_up(&repository, computer, failed);
        assert_eq!(report.warnings.len(), failed.len());

        let expected = expected(failed);
        assert_eq!(recorded(&repository, &report), expected, "{shown}");

        let list = workspace.run([&"list"]).succeeded();
        let id = report.backup_id.to_string();
        let mut lines = list.stdout.lines().filter(|line| line.starts_with(&id));
        let line = lines.next().unwrap();
        let rest = line.splitn(3, "  ").last().unwrap();
        assert_eq!(rest, format!("disk  {size} bytes  {shown}  Fake NVMe 1"));
    }
    let list = workspace.run([&"list"]).succeeded();
    assert_eq!(list.stdout.lines().count(), 4, "{list:?}");
}

/// Windows can name a writer as failed and give no reason, which a manifest cannot record.
#[test]
fn failed_writer_without_a_code_does_not_stop_the_backup() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();
    let repository = Repository::open(&workspace.repo()).unwrap();
    let failed = |code| FailedWriter {
        class_id: [1; 16],
        name: "writer".into(),
        code: HResult(code),
    };

    let (report, _) = back_up(&repository, "PC-1", &[failed(0)]);

    let failed = failed(0x8000_FFFF);
    let recorded = recorded(&repository, &report);
    assert_eq!(recorded, expected(std::slice::from_ref(&failed)));
    let FailedWriter { name, code, .. } = failed;
    assert_eq!(report.warnings, [Warning::WriterFailed { name, code }]);
}
