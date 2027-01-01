//! A backup holds one moment, although other programs write all the time. The disks are images of
//! the harness, which refuses every computer other than a hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use common::child::{Child, run_as_child};
use common::files::read_files;
use common::fixtures::Fixture;
use common::folder::Folder;
use common::run::{back_up, back_up_with_references, new_repository, restore_to_image};
use common::stored::{Stored, volumes};
use common::vhdx::Harness;
use common::vhdx::disks::{Disk, Kind};
use common::vhdx::volumes::{FileSystem, NewVolume};
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_windows::{Devices, VssSnapshots};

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

/// The number that a backup holds of each volume, in the order of the disk.
fn stored_numbers(repository: &Repository, backup: &ObjectId) -> Vec<u64> {
    let manifest = repository.manifest(backup).unwrap();
    let number = |stream| {
        let stored = Stored::read(repository, stream);
        let marked = stored.contents().flat_map(|content| {
            let (blocks, _) = content.as_chunks::<BLOCK_LEN>();
            let marked = blocks.iter().filter(|it| it.starts_with(MARK));
            marked.map(|it| it.to_vec()).collect::<Vec<_>>()
        });
        let marked: Vec<_> = marked.collect();
        let [found] = &marked[..] else {
            panic!("{} blocks with a number", marked.len());
        };
        number_of(found)
    };
    volumes(manifest.content())
        .into_iter()
        .map(number)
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
        let devices = Devices::default();
        let report = back_up(&devices, number, &VssSnapshots::new(&devices), &repository);
        let numbers = stored_numbers(&repository, &report.backup_id);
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
