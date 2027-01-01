//! The source of a disk backup on a real Windows: what it opens, how it reads, and one whole
//! backup. The disk is an image of the harness, which refuses every computer other than a hosted
//! runner.
#![cfg(windows)]

#[path = "../../skugga-repo/tests/common/ledger.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod ledger;
#[path = "../../skugga-repo/tests/common/vhdx.rs"]
#[allow(dead_code, reason = "shared with the tests of the harness")]
mod vhdx;

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Barrier;
use std::thread;
use std::time::{Duration, Instant};

use skugga_engine::backup::Control;
use skugga_engine::disk::{
    BitLocker, DiskBackup, DiskBackupOptions, SnapshotDevice, SnapshotProvider, SnapshotSession,
    SourceDisk, SystemClock, Volume,
};
use skugga_engine::progress::Progress;
use skugga_engine::report::{Report, Warning};
use skugga_format::manifest::{Consistency, FileSystem, SourceKind, StreamContent};
use skugga_repo::cancel::CancelToken;
use skugga_repo::{CreateOptions, Repository};
use skugga_windows::{Devices, VssSnapshots, WindowsDisk};
use vhdx::disks::{Disk, Kind};
use vhdx::volumes::{self, NewVolume};
use vhdx::{Harness, Vhdx};

const MIB: usize = 1 << 20;
/// Of the file on the volume.
const FILE_LEN: usize = 64 * MIB;
/// A snapshot has this in its path.
const SNAPSHOT: &str = "HarddiskVolumeShadowCopy";

/// With room for what Windows keeps for a snapshot.
fn attached(harness: &Harness) -> Vhdx<'_> {
    let vhdx = harness.create_sized("source", 1, 512).unwrap();
    vhdx.attach().unwrap();
    vhdx
}

/// Makes a partition table and one volume, and a file on that.
fn with_file<'a>(vhdx: &'a Vhdx) -> Disk<'a> {
    let disk = Disk::of(vhdx).unwrap();
    let new = NewVolume {
        start_mib: None,
        mib: None,
        file_system: volumes::FileSystem::Ntfs { cluster_size: 4096 },
    };
    disk.change(Kind::AddVolume(new)).unwrap();
    let mut file = File::create(disk.root().unwrap().join("file")).unwrap();
    file.write_all(&blocks(0, FILE_LEN)).unwrap();
    file.sync_all().unwrap();
    disk
}

const BLOCK_LEN: usize = 4096;
const MARK: &[u8; 8] = b"T BLOCK ";

/// Content of which every block of 4 KiB says its number.
fn blocks(first: u64, len: usize) -> Vec<u8> {
    let mut content = vec![0; len];
    for (number, block) in (first..).zip(content.as_chunks_mut::<BLOCK_LEN>().0) {
        for (index, word) in (0..).zip(block.as_chunks_mut::<8>().0) {
            *word = (number * 512 + index).to_le_bytes();
        }
        block[..8].copy_from_slice(MARK);
        block[8..16].copy_from_slice(&number.to_le_bytes());
    }
    content
}

/// Devices refuse memory that is not aligned to the sector.
struct Aligned {
    bytes: Vec<u8>,
    start: usize,
}

impl Aligned {
    fn new(len: usize) -> Self {
        let bytes = vec![0; len + BLOCK_LEN];
        let start = bytes.as_ptr().addr().wrapping_neg() % BLOCK_LEN;
        Self { bytes, start }
    }

    fn get(&mut self) -> &mut [u8] {
        let end = self.start + self.bytes.len() - BLOCK_LEN;
        &mut self.bytes[self.start..end]
    }
}

/// 1 MiB of the file, at its position in the volume.
struct Piece {
    offset: u64,
    content: Vec<u8>,
}

/// Looks for the file on the disk, with a handle and reads of its own.
fn find_pieces(disk: u32, volume: &Volume) -> Vec<Piece> {
    let mut disk = File::open(disk_path(disk)).unwrap();
    let mut buffer = Aligned::new(MIB);
    let mut pieces = Vec::new();
    for offset in (0..volume.len / MIB as u64).map(|index| index * MIB as u64) {
        disk.seek(SeekFrom::Start(volume.offset + offset)).unwrap();
        let found = buffer.get();
        disk.read_exact(found).unwrap();
        if !found.starts_with(MARK) {
            continue;
        }
        let number = u64::from_le_bytes(found[8..16].try_into().unwrap());
        // Another one if the file ends or is continued elsewhere.
        if number < (FILE_LEN / BLOCK_LEN) as u64 && *found == blocks(number, MIB)[..] {
            let content = found.to_vec();
            pieces.push(Piece { offset, content });
        }
    }
    println!("{} pieces of the file on the disk", pieces.len());
    pieces
}

fn disk_path(number: u32) -> String {
    format!(r"\\.\PhysicalDrive{number}")
}

/// Reads other pieces with each of 4 threads, until `most_at_once` says that 4 reads were in
/// progress. Every read has to return its piece.
fn read_with_four_threads(
    pieces: &[Piece],
    read: impl Fn(u64, &mut [u8]) -> io::Result<()> + Sync,
    most_at_once: impl Fn() -> usize,
) {
    const THREADS: usize = 4;
    const LIMIT: Duration = Duration::from_secs(60);
    assert!(pieces.len() >= 4 * THREADS);
    let started = Instant::now();
    let barrier = Barrier::new(THREADS);
    let read_some = |first: usize| {
        let mut buffer = Aligned::new(MIB);
        barrier.wait();
        for piece in pieces.iter().skip(first).step_by(THREADS) {
            read(piece.offset, buffer.get()).unwrap();
            assert!(*buffer.get() == piece.content[..], "at {}", piece.offset);
        }
    };
    let read_some = &read_some;
    let read_all = || {
        thread::scope(|scope| {
            let start = |first| drop(scope.spawn(move || read_some(first)));
            (0..THREADS).for_each(start);
        });
    };
    // At least once, so that the bytes are compared whatever was counted before.
    loop {
        read_all();
        if most_at_once() >= THREADS || started.elapsed() >= LIMIT {
            break;
        }
    }
    println!("{} at once after {:?}", most_at_once(), started.elapsed());
    assert_eq!(most_at_once(), THREADS);
}

fn open_snapshot(
    snapshots: &VssSnapshots,
    volume: &Volume,
) -> (Box<dyn SnapshotSession>, Box<dyn SnapshotDevice>) {
    let mut session = snapshots.session();
    session.initialize().unwrap();
    session.gather_metadata().unwrap();
    session.start_set().unwrap();
    session.add_volumes(std::slice::from_ref(volume)).unwrap();
    session.prepare().unwrap();
    session.create().unwrap();
    println!("failed writers: {:?}", session.failed_writers().unwrap());
    let device = session.open(volume).unwrap();
    session.expect_present(volume).unwrap();
    (session, device)
}

/// AC-31, for the disk and for the snapshot, which is what a backup reads the volume from.
#[test]
fn disk_source_serves_four_reads_at_once() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness);
    let _disk = with_file(&vhdx);
    let number = vhdx.disk_number().unwrap();
    let devices = Devices::default();
    let source = WindowsDisk::open(&devices, number).unwrap();
    let description = source.describe().unwrap();
    println!("{description:?}");
    let [volume] = &description.volumes[..] else {
        panic!("one volume was expected");
    };
    assert!(volume.is_ntfs && volume.bitlocker == BitLocker::Off);
    let most_at_once = |path: &str| {
        let opened = devices.opened();
        let of_path = opened.iter().filter(|it| it.path.contains(path));
        of_path.map(|it| it.most_at_once).max().unwrap()
    };

    let pieces = find_pieces(number, volume);
    read_with_four_threads(
        &pieces,
        |offset, buf| source.read_at(volume.offset + offset, buf),
        || most_at_once(&disk_path(number)),
    );

    let (session, device) = open_snapshot(&VssSnapshots::new(&devices), volume);
    assert_eq!(device.size(), volume.len);
    read_with_four_threads(
        &pieces,
        |offset, buf| device.read_at(offset, buf),
        || most_at_once(SNAPSHOT),
    );
    // The second boot sector, after the last cluster.
    let mut sector = Aligned::new(512);
    device.read_at(volume.len - 512, sector.get()).unwrap();
    assert_eq!(&sector.get()[3..11], b"NTFS    ");
    drop(device);
    drop(session);
}

/// An empty folder for a repository, on a disk that the runner had before.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("skugga-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        Self(folder)
    }

    fn repository(&self) -> Repository {
        Repository::create(&self.0, &CreateOptions::default()).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn back_up(devices: &Devices, disk: u32, repository: &Repository) -> Report {
    let backup = DiskBackup {
        disk: &WindowsDisk::open(devices, disk).unwrap(),
        snapshots: &VssSnapshots::new(devices),
        repository,
        options: &DiskBackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
        notice: &|notice| println!("{notice:?}"),
        clock: &SystemClock,
    };
    let report = backup.run(NonZeroUsize::new(4).unwrap()).unwrap();
    println!("{report:?}");
    report
}

#[test]
fn skeleton_backup_of_a_running_volume() {
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness);
    let _disk = with_file(&vhdx);
    let folder = Folder::new("skeleton");
    let repository = folder.repository();

    let number = vhdx.disk_number().unwrap();
    let report = back_up(&Devices::default(), number, &repository);

    // One of the writers can fail on a runner at any time.
    let is_expected = |it: &Warning| matches!(it, Warning::WriterFailed { .. });
    assert!(report.warnings.iter().all(is_expected));
    assert!(report.snapshot_time.is_some());
    let list = repository.backups().unwrap();
    assert!(list.damaged.is_empty(), "{:?}", list.damaged);
    let ids: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
    assert_eq!(ids, [report.backup_id]);

    let manifest = repository.manifest(&report.backup_id).unwrap();
    let content = manifest.content();
    assert_eq!(content.info.source, SourceKind::Disk);
    assert_eq!(content.info.host, skugga_os::computer_name().unwrap());
    let streams = content.streams.iter();
    let stored: Vec<_> = streams
        .filter(|stream| stream.content != StreamContent::NotStored)
        .collect();
    let [volume] = stored[..] else {
        panic!("{stored:?}");
    };
    assert_eq!(volume.content, StreamContent::UsedUnits);
    assert_eq!(volume.consistency, Consistency::Vss);
    assert_eq!(volume.file_system, FileSystem::Ntfs);
    // More than the file, and less than all.
    assert!((FILE_LEN as u64..volume.len).contains(&report.used_bytes));
}

/// AC-07. That the record is complete is shown by the source search: no other file of the crate
/// may name a device.
#[test]
fn source_opens_are_read_only() {
    const FILE_READ_DATA: u32 = 1;
    let harness = Harness::start().unwrap();
    let vhdx = attached(&harness);
    let disk = with_file(&vhdx);
    let folder = Folder::new("read-only");
    let repository = folder.repository();
    let devices = Devices::default();

    let number = vhdx.disk_number().unwrap();
    back_up(&devices, number, &repository);

    let opened = devices.opened();
    println!("{opened:#?}");
    let with_access = |access| opened.iter().filter(move |it| it.access == access);
    let asked = with_access(0).count();
    let read: Vec<_> = with_access(FILE_READ_DATA).map(|it| &it.path).collect();
    assert_eq!(asked + read.len(), opened.len());
    // A second snapshot is taken if a writer fails, but only the last is opened.
    let [source, snapshot] = read[..] else {
        panic!("{read:?}");
    };
    assert_eq!(*source, disk_path(number));
    assert!(snapshot.contains(SNAPSHOT), "{snapshot}");
    let root = disk.root().unwrap();
    let root = root.to_str().unwrap().trim_end_matches('\\');
    let is_own = |path: &str| path.eq_ignore_ascii_case(root);
    assert!(with_access(0).any(|it| is_own(&it.path)));
}
