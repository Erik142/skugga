//! What a restore and a backup demand of any target and source, not only of image files.
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;

use std::fs;
use std::io;
use std::path::Path;

use backup_run::{new_repository, run};
use images::{Image, noise};
use imgtool_engine::Error;
use imgtool_engine::image::ImageFile;
use imgtool_engine::target::{BlockTarget, DiskGeometry};
use imgtool_engine::target_file::{Existing, TargetFile};
use stored_backup::{CHUNK, StoredBackup};
use tempfile::TempDir;

/// A disk, which keeps what is on it until it is written.
#[derive(Default)]
struct Disk {
    bytes: Vec<u8>,
    geometry: Option<DiskGeometry>,
    /// Refuses in `prepare`, as a disk that is too small does.
    too_small: bool,
    operations: Vec<&'static str>,
}

impl BlockTarget for Disk {
    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }

    fn prepare(&mut self, geometry: DiskGeometry) -> Result<(), Error> {
        self.operations.push("prepare");
        if self.too_small {
            return Err(Error::InvalidArgument {
                detail: "the target is too small",
            });
        }
        self.geometry = Some(geometry);
        self.bytes.resize(geometry.len as usize, 0xAA);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        self.operations.push("write");
        self.bytes[offset as usize..][..bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    fn write_zeros(&mut self, offset: u64, len: u64) -> io::Result<()> {
        self.operations.push("zeros");
        self.bytes[offset as usize..][..len as usize].fill(0);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.operations.push("flush");
        Ok(())
    }
}

#[test]
fn used_zero_chunk_is_written_as_zeros() {
    let content = [noise(1, CHUNK), vec![0; CHUNK]].concat();
    let image = Image::new(std::slice::from_ref(&content));
    let start = image.partitions[0].start;
    let stored = StoredBackup::of(image);
    let mut disk = Disk {
        bytes: vec![0xAA; stored.image.len()],
        ..Disk::default()
    };

    stored.restore_to(&mut disk).unwrap();

    assert!(
        disk.bytes[start..][..content.len()] == content,
        "stale bytes"
    );
}

#[test]
fn target_learns_the_geometry_before_anything_is_changed_and_can_refuse() {
    let stored = StoredBackup::new();
    let mut disk = Disk {
        too_small: true,
        ..Disk::default()
    };

    let result = stored.restore_to(&mut disk);

    // Not `IncompleteTarget`: nothing was changed.
    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
    assert_eq!(disk.operations, ["prepare"]);

    let mut disk = Disk::default();
    stored.restore_to(&mut disk).unwrap();
    let geometry = disk.geometry.unwrap();
    assert_eq!(geometry.len, stored.image.len() as u64);
    assert_eq!(geometry.sector_size, 512);
}

#[test]
fn backup_table_is_flushed_before_the_primary_one_is_written() {
    let stored = StoredBackup::new();
    let mut disk = Disk::default();

    stored.restore_to(&mut disk).unwrap();

    let end = &disk.operations[disk.operations.len() - 5..];
    assert_eq!(end, ["flush", "write", "flush", "write", "flush"]);
}

#[test]
fn backup_refuses_an_image_inside_the_repository_itself() {
    let (root, repository) = new_repository(CHUNK);
    let path = root.path().join("tmp/disk.img");
    fs::create_dir_all(root.path().join("tmp")).unwrap();
    fs::write(&path, Image::new(&[noise(1, CHUNK)]).bytes).unwrap();

    let result = run(&ImageFile::open(&path).unwrap(), &repository);

    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
    assert!(path.exists());
}

#[test]
fn restore_refuses_a_target_inside_the_repository_that_it_reads() {
    let stored = StoredBackup::new();
    let unrelated = TempDir::new().unwrap();
    let path = stored.root.path().join("restored.img");
    let mut target = TargetFile::open(&path, unrelated.path(), Existing::Refuse).unwrap();

    let result = stored.restore_to(&mut target);

    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
    assert!(!path.exists());
}
