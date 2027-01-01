//! A backup holds one moment, although other programs write all the time. The disks are images of
//! the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use common::child::{Child, run_as_child};
use common::device::Device;
use common::files::read_files;
use common::fixtures::Fixture;
use common::folder::Folder;
use common::reference::{RawVolume, is_shadow_storage};
use common::run::{back_up, back_up_with_references, new_repository, restore_to_image, watched};
use common::seam::{Read as SnapshotRead, Watcher};
use common::stored::{Stored, volumes};
use common::vhdx::Harness;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::volumes::{FileSystem, NewVolume};
use skugga_engine::disk::Volume;
use skugga_format::manifest::Stream;
use skugga_repo::Repository;
use skugga_windows::Devices;

/// What the other process says as soon as it has written for a while.
const WRITING: &str = "writing";

/// Calls `write` with 1, 2 and so on until the test closes the input of this process.
fn write_until_told(mut write: impl FnMut(u64)) {
    const BEFORE: u64 = 300;
    (1..=BEFORE).for_each(&mut write);
    eprintln!("{WRITING}");
    let is_wanted = &AtomicBool::new(true);
    thread::scope(|scope| {
        scope.spawn(move || {
            io::stdin().read_to_end(&mut Vec::new()).unwrap();
            is_wanted.store(false, Ordering::SeqCst);
        });
        let wanted = (BEFORE + 1..).take_while(|_| is_wanted.load(Ordering::SeqCst));
        wanted.for_each(write);
    });
}

/// The folder that the other process works in.
const BUSY: &str = "busy";

/// The other process of AC-02, which makes, changes and deletes files of up to 32 KiB. It is slow
/// enough that Windows keeps the snapshot: that has to hold the old content of what changes.
fn change_files(root: &Path) {
    const FILES: u64 = 50;
    const PAUSE: Duration = Duration::from_millis(10);
    let busy = root.join(BUSY);
    fs::create_dir(&busy).unwrap();
    write_until_told(|number| {
        // An odd factor, so that the steps have no short period.
        let random = number.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 20;
        let folder = busy.join((random % 7).to_string());
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join((random % FILES).to_string());
        let content = number
            .to_le_bytes()
            .repeat(1 + (random >> 10) as usize % 4096);
        match (path.exists(), random >> 30 & 3) {
            (true, 0 | 1) => fs::remove_file(path).unwrap(),
            (true, 2) => overwrite_rest(&path, &content),
            _ => fs::write(path, content).unwrap(),
        }
        thread::sleep(PAUSE);
    });
}

/// Writes from the middle on, so that only the first part of the file stays.
fn overwrite_rest(path: &Path, content: &[u8]) {
    let mut file = File::options().write(true).open(path).unwrap();
    let middle = file.metadata().unwrap().len() / 2;
    file.seek(SeekFrom::Start(middle)).unwrap();
    file.write_all(content).unwrap();
}

/// AC-02. Windows reads the files of the restored volume.
#[test]
fn files_match_the_moment_of_the_snapshot() {
    run_as_child(change_files);
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("moment", 1, 512).unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    let fixture = Fixture {
        mib: None,
        ..Fixture::new(4096)
    };
    fixture.make(&disk);
    let root = disk.root().unwrap();
    let folder = Folder::new("moment");
    let repository = new_repository(folder.path());

    let child = Child::start("files_match_the_moment_of_the_snapshot", &root);
    assert_eq!(child.line(), WRITING);
    let number = vhdx.disk_number().unwrap();
    let (report, references) = back_up_with_references(number, &repository, folder.path());
    child.finish();

    let [reference] = &references[..] else {
        panic!("{} volumes", references.len());
    };
    let busy = reference.files.keys().filter(|it| it.starts_with(BUSY));
    println!("{} files of the other process", busy.clone().count());
    assert!(busy.count() > 0);
    // The process went on after the snapshot.
    assert!(read_files(&root) != reference.files);

    // Both disks have the same ids, so Windows must not see both.
    vhdx.detach().unwrap();
    let image = folder.path().join("restored.img");
    restore_to_image(&repository, &report.backup_id, &image);
    let restored = harness.create_copy("restored", &image).unwrap();
    restored.attach().unwrap();
    let root = Disk::of(&restored).unwrap().find_root().unwrap();
    assert_eq!(read_files(&root), reference.files);
}

const BLOCK_LEN: usize = 4096;
const MARK: &[u8; 8] = b"T NUMBER";

/// Of a whole cluster, which NTFS writes in place.
fn block(number: u64) -> Vec<u8> {
    let mut block = number.to_le_bytes().repeat(BLOCK_LEN / 8);
    block[..8].copy_from_slice(MARK);
    block
}

/// Panics if a part is of another number.
fn number_of(found: &[u8]) -> u64 {
    let number = u64::from_le_bytes(found[8..16].try_into().unwrap());
    assert!(*found == block(number), "not all of {number}");
    number
}

/// The other process of AC-03, which writes each number to the first file, and then to the second.
/// `list` has the path of a file on each line.
fn count_up(list: &Path) {
    let list = fs::read_to_string(list).unwrap();
    let mut files: Vec<_> = list
        .lines()
        .map(|path| File::create_new(path).unwrap())
        .collect();
    write_until_told(|number| {
        for file in &mut files {
            file.seek(SeekFrom::Start(0)).unwrap();
            file.write_all(&block(number)).unwrap();
            file.sync_all().unwrap();
        }
    });
}

/// The places of the blocks with a number in `bytes`, which start at `offset`.
fn marked(offset: u64, bytes: &[u8]) -> Vec<(u64, &[u8])> {
    let blocks = (offset..).step_by(BLOCK_LEN).zip(bytes.chunks(BLOCK_LEN));
    blocks.filter(|(_, it)| it.starts_with(MARK)).collect()
}

/// One snapshot of a backup.
struct Snapshot {
    volume: Volume,
    path: String,
    /// By the place of each block with a number that the backup has read, the file it belongs to.
    owners: BTreeMap<u64, String>,
}

/// Asks who owns each block with a number, which only the snapshot knows.
struct Owners {
    devices: Devices,
    /// In the order of the disk.
    snapshots: Mutex<Vec<Snapshot>>,
}

impl Watcher for Owners {
    fn created(&self, volume: &Volume) {
        // The backup has just opened it.
        let path = self.devices.opened().pop().unwrap().path;
        self.snapshots.lock().unwrap().push(Snapshot {
            volume: volume.clone(),
            path,
            owners: BTreeMap::new(),
        });
    }

    fn read(&self, read: &SnapshotRead<'_>) {
        let places = marked(read.offset, read.bytes).into_iter();
        let clusters: Vec<_> = places.map(|(place, _)| place / BLOCK_LEN as u64).collect();
        if clusters.is_empty() {
            return;
        }
        let mut snapshots = self.snapshots.lock().unwrap();
        let snapshot = snapshots.iter_mut().find(|it| it.volume == *read.volume);
        let snapshot = snapshot.unwrap();
        let owners = Device::volume(&snapshot.path).owners(&clusters).into_iter();
        let owners = owners.map(|(cluster, owner)| (cluster * BLOCK_LEN as u64, owner));
        snapshot.owners.extend(owners);
    }
}

/// The number that a backup holds of one volume. Shadow storage can have another one, which does
/// not count.
fn stored_number(repository: &Repository, stream: &Stream, snapshot: &Snapshot) -> u64 {
    let (mut offset, mut blocks) = (0, Vec::new());
    for content in Stored::read(repository, stream).contents() {
        let found = marked(offset, &content).into_iter();
        blocks.extend(found.map(|(place, block)| (place, block.to_vec())));
        offset += content.len() as u64;
    }
    let owner = |place: &u64| snapshot.owners.get(place).map(String::as_str);
    for (place, _) in &blocks {
        let (path, owner) = (&snapshot.path, owner(place));
        println!("{path}: a block with a number at {place}, of {owner:?}");
    }
    let all = blocks.len();
    blocks.retain(|(place, _)| !owner(place).is_some_and(is_shadow_storage));
    println!("{} blocks of shadow storage skipped", all - blocks.len());
    let [(_, found)] = &blocks[..] else {
        panic!("{} blocks with a number", blocks.len());
    };
    number_of(found)
}

/// Backs up, and returns the number of each volume in the order of the disk.
fn back_up_numbers(disk: u32, repository: &Repository) -> Vec<u64> {
    let devices = Devices::default();
    let owners = Arc::new(Owners {
        devices: devices.clone(),
        snapshots: Mutex::default(),
    });
    let report = back_up(
        &devices,
        disk,
        &watched(&devices, owners.clone()),
        repository,
    );
    let manifest = repository.manifest(&report.backup_id).unwrap();
    let volumes = volumes(manifest.content());
    let snapshots = owners.snapshots.lock().unwrap();
    assert_eq!(volumes.len(), snapshots.len());
    let pairs = volumes.into_iter().zip(&*snapshots);
    pairs
        .map(|(stream, snapshot)| stored_number(repository, stream, snapshot))
        .collect()
}

/// AC-03, three times in a row.
#[test]
fn several_volumes_share_one_moment() {
    run_as_child(count_up);
    let harness = Harness::start().unwrap();
    let vhdx = harness.create_sized("volumes", 3, 512).unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    let new = NewVolume {
        start_mib: None,
        mib: Some(1 << 10),
        file_system: FileSystem::Ntfs { cluster_size: 4096 },
    };
    for _ in 0..2 {
        disk.change(Kind::AddVolume(new)).unwrap();
    }
    let folder = Folder::new("volumes");
    let repository = new_repository(folder.path());
    let files: Vec<PathBuf> = disk.roots().iter().map(|it| it.join("number")).collect();
    let list = folder.path().join("list");
    let lines: Vec<_> = files.iter().map(|file| file.to_str().unwrap()).collect();
    fs::write(&list, lines.join("\n")).unwrap();

    let child = Child::start("several_volumes_share_one_moment", &list);
    assert_eq!(child.line(), WRITING);
    let number = vhdx.disk_number().unwrap();
    let mut last = 0;
    for _ in 0..3 {
        let numbers = back_up_numbers(number, &repository);
        println!("{numbers:?}");
        let [first, second] = numbers[..] else {
            panic!("{} volumes", numbers.len());
        };
        assert!(second <= first, "the second volume is of a later moment");
        // The program never is further ahead than this.
        assert!(first <= second + 1, "the first volume is of a later moment");
        assert!(first > last, "nothing was written since the last backup");
        last = first;
    }
    child.finish();
    let running = number_of(&fs::read(&files[0]).unwrap());
    assert!(running > last, "{running}");
}
