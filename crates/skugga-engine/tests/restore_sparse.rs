//! A restored image takes no space for what is unused (image-restore FR-05, windows-storage
//! FR-20).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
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
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "support/restore_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restore_run;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

use backup_run::{new_repository, run};
use gpt_builder::{Entry, GptImage, name};
use images::{SECTOR, noise};
use ntfs_builder::Boot;
use ntfs_image::{START, write_volume};
use ntfs_volume::Volume;
use restore_run::restore_quietly;
use skugga_engine::source::MemorySource;
use skugga_engine::target_file::{Existing, TargetFile};
use tempfile::TempDir;

const LEN: usize = 1 << 30;
const MAX_OCCUPIED: u64 = 64 << 20;
const CHUNK: usize = 256 << 10;
const CLUSTER: usize = 4096;
/// The used data: 16 runs of 16 clusters, 1 MiB in total.
const RUNS: usize = 16;
const RUN_CLUSTERS: usize = 16;

/// A disk with an NTFS volume of which 1 MiB is used, besides the system files. All free space is
/// zero, so that a restored image equals it.
fn image() -> Vec<u8> {
    let clusters = (LEN - 2 * START) / CLUSTER - 1;
    let volume = Volume {
        boot: Boot {
            total_sectors: (clusters * CLUSTER / SECTOR) as u64,
            ..Boot::DEFAULT
        },
        cluster_size: CLUSTER,
        record_size: 1024,
        mft: vec![(4, 2)],
        bitmap: vec![(6, clusters.div_ceil(8 * CLUSTER) as u64)],
        log: vec![(20, 50)],
        flags: 0,
    };
    let mut bitmap = vec![0; clusters.div_ceil(8)];
    // The system files.
    bitmap[..72 / 8].fill(0xFF);
    let mut image = vec![0; LEN];
    for run in 0..RUNS {
        let first = 1024 + run * (clusters / RUNS / 8 * 8);
        bitmap[first / 8..][..RUN_CLUSTERS / 8].fill(0xFF);
        let content = noise(run as u64, RUN_CLUSTERS * CLUSTER);
        image[START + first * CLUSTER..][..content.len()].copy_from_slice(&content);
    }
    write_volume(&mut image, &volume, &bitmap);

    let entry = Entry {
        // Basic data, so that only the used clusters are stored.
        type_guid: *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7",
        guid: [2; 16],
        first_lba: (START / SECTOR) as u64,
        // The backup boot sector follows the last cluster.
        last_lba: ((START + clusters * CLUSTER) / SECTOR) as u64,
        attributes: 0,
        name: name("sparse"),
    };
    let tables = GptImage::new(SECTOR, (LEN / SECTOR) as u64, vec![Some(entry)]);
    for (offset, bytes) in tables.extents() {
        image[offset as usize..][..bytes.len()].copy_from_slice(&bytes);
    }
    image
}

/// Bytes on disk.
fn occupied(path: &Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).unwrap().blocks() * 512
    }
    #[cfg(windows)]
    skugga_os::allocated_size(&File::open(path).unwrap()).unwrap()
}

/// Whether the file system of a directory leaves out what is not written.
#[cfg(unix)]
fn supports_sparse_files(directory: &Path) -> bool {
    use std::io::{Seek, SeekFrom};

    let path = directory.join("probe");
    let mut file = File::create(&path).unwrap();
    file.set_len(LEN as u64).unwrap();
    file.seek(SeekFrom::Start(LEN as u64 / 2)).unwrap();
    file.write_all(&[1; CLUSTER]).unwrap();
    file.sync_all().unwrap();
    let occupied = occupied(&path);
    fs::remove_file(path).unwrap();
    occupied < MAX_OCCUPIED
}

/// Compares piece by piece, because the file is large.
fn assert_holds(path: &Path, expected: &[u8], case: &str) {
    assert_eq!(fs::metadata(path).unwrap().len(), expected.len() as u64);
    let mut file = File::open(path).unwrap();
    let mut found = vec![0; 1 << 20];
    for (piece, expected) in expected.chunks(found.len()).enumerate() {
        file.read_exact(&mut found).unwrap();
        assert!(found == expected, "{case}: MiB {piece} differs");
    }
}

#[cfg(unix)]
#[test]
fn restored_image_is_sparse() {
    let directory = TempDir::new().unwrap();
    if !supports_sparse_files(directory.path()) {
        println!("not applied: the temporary directory does not support sparse files");
        return;
    }
    assert_restores_are_sparse(&directory);
}

#[cfg(windows)]
#[test]
fn restored_image_is_sparse_on_ntfs() {
    let directory = TempDir::new().unwrap();
    let file = File::create(directory.path().join("probe")).unwrap();
    // Otherwise this would show nothing.
    let volume = skugga_os::volume(&file).unwrap();
    assert_eq!(volume, skugga_os::Volume::LocalNtfs);
    assert_restores_are_sparse(&directory);
}

/// Restores to a new file and over an old one.
fn assert_restores_are_sparse(directory: &TempDir) {
    let (root, repository) = new_repository(CHUNK);
    let backup = run(&MemorySource::new(image()), &repository).unwrap();
    assert!(backup.used_bytes < 2 << 20, "{backup:?}");
    // Without holes, and larger than what a restored image may take.
    let old = directory.path().join("old.img");
    let mut file = File::create(&old).unwrap();
    let block = vec![0xA5; 1 << 20];
    for _ in 0..2 * (MAX_OCCUPIED >> 20) {
        file.write_all(&block).unwrap();
    }
    file.sync_all().unwrap();
    drop(file);
    assert!(occupied(&old) > MAX_OCCUPIED);
    let image = image();

    for path in [&directory.path().join("new.img"), &old] {
        let case = path.display().to_string();
        let mut target = TargetFile::open(path, root.path(), Existing::Overwrite).unwrap();
        restore_quietly(&repository, &backup.backup_id, &mut target).unwrap();
        // On Windows, nobody can read the file while it is locked.
        drop(target);

        let occupied = occupied(path);
        println!("{case}: {occupied} bytes on disk");
        assert!(occupied <= MAX_OCCUPIED, "{case}: {occupied}");
        assert_holds(path, &image, &case);
    }
}
