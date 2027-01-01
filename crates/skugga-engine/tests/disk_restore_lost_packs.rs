//! Packs that are gone once the target is offline, because a link led from the repository to it.
//! Then nothing may be written (write-guard BR-08, disk-restore FR-12).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "support/fake_target_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fake_target_disk;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod links;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "support/ntfs_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_image;
#[path = "support/ntfs_partition.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod ntfs_partition;
#[path = "support/ntfs_volume.rs"]
mod ntfs_volume;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_disk.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_disk;

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use backup_run::run;
use fake_target_disk::Event;
use images::{Image, SECTOR, noise};
use links::symlink;
use skugga_engine::Error;
use skugga_engine::source::MemorySource;
use skugga_repo::error::{MissingObject, StorageOp};
use skugga_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};
use stored_disk::{CHUNK, MIB, Stored};

fn packs(stored: &Stored) -> Vec<ObjectName> {
    let storage = LocalStorage::new(stored.root.path());
    let packs = storage.list(ObjectKind::Pack).unwrap();
    packs.iter().map(|pack| pack.name).collect()
}

/// Restores to a disk, and calls `interrupt` once that is offline. Expects that nothing was written
/// and that the disk is as online as before.
fn interrupted(
    stored: &Stored,
    was_online: bool,
    interrupt: impl FnMut() + 'static,
    case: &str,
) -> Error {
    let mut disk = stored.disk(SECTOR);
    disk.description.was_online = was_online;
    disk.is_online = was_online;
    disk.after_offline = Box::new(interrupt);

    let result = stored.restore(&mut disk);

    let expected: &[_] = match was_online {
        true => &[Event::Offline, Event::Online],
        false => &[Event::Offline],
    };
    assert_eq!(disk.events, expected, "{case}");
    assert!(disk.is_unchanged(), "{case}");
    result.expect_err(case)
}

/// What happens to a pack.
#[derive(Debug, Clone, Copy)]
enum Loss {
    Missing,
    /// By one byte.
    Shorter,
}

impl Loss {
    fn inflict(self, pack: &Path) {
        match self {
            Self::Missing => fs::remove_file(pack).unwrap(),
            Self::Shorter => {
                let file = File::options().write(true).open(pack).unwrap();
                file.set_len(file.metadata().unwrap().len() - 1).unwrap();
            }
        }
    }
}

#[test]
fn each_needed_pack_is_looked_for_again_before_the_first_write() {
    let mut stored = Stored::new(SECTOR);
    // The next backup needs the pack of the first one, and has one of its own.
    stored.source[MIB] ^= 1;
    let source = MemorySource::new(stored.source.clone());
    stored.id = run(&source, &stored.repository).unwrap().backup_id;
    let packs = packs(&stored);
    assert_eq!(packs.len(), 2);
    for pack in packs {
        let path = stored.root.path().join(pack.to_string());
        let content = fs::read(&path).unwrap();
        for (loss, was_online) in [
            (Loss::Missing, true),
            (Loss::Missing, false),
            (Loss::Shorter, true),
            (Loss::Shorter, false),
        ] {
            let case = format!("{pack}, {loss:?}, was online: {was_online}");
            let lost = path.clone();

            let error = interrupted(&stored, was_online, move || loss.inflict(&lost), &case);

            let is_expected = match (loss, &error) {
                (Loss::Missing, Error::Missing { object }) => *object == MissingObject::File(pack),
                (Loss::Shorter, Error::Corrupt { object, .. }) => *object == pack,
                _ => false,
            };
            assert!(is_expected, "{case}: {error:?}");
            fs::write(&path, &content).unwrap();
        }
    }
    stored.restore(&mut stored.disk(SECTOR)).unwrap();
}

/// Moves a part of the repository into `elsewhere`, and puts a link in its place. Returns where it is
/// now.
fn move_behind_link(path: &Path, elsewhere: &Path) -> PathBuf {
    let moved = elsewhere.join("moved");
    fs::rename(path, &moved).unwrap();
    symlink(&moved, path).unwrap();
    moved
}

#[test]
fn place_behind_a_link_that_went_offline_with_the_disk_is_noticed() {
    for depth in 0..3 {
        let stored = Stored::new(SECTOR);
        let pack = stored.root.path().join(packs(&stored)[0].to_string());
        // The pack, its folder or the folder of all packs.
        let linked = pack.ancestors().nth(depth).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let moved = move_behind_link(linked, elsewhere.path());
        let case = linked.display().to_string();
        let hidden = elsewhere.path().join("offline");

        let (from, to) = (moved.clone(), hidden.clone());
        let error = interrupted(
            &stored,
            true,
            move || fs::rename(&from, &to).unwrap(),
            &case,
        );

        let is_expected = match depth {
            0 => matches!(error, Error::Missing { .. }),
            // A link that leads nowhere does not say whether the packs exist.
            _ => matches!(&error, Error::Storage { op, .. } if *op == StorageOp::Len),
        };
        assert!(is_expected, "{case}: {error:?}");

        // A link that stays is no obstacle.
        fs::rename(hidden, moved).unwrap();
        stored.restore(&mut stored.disk(SECTOR)).unwrap();
    }
}

#[test]
fn pack_of_another_backup_is_not_looked_for() {
    let stored = Stored::new(SECTOR);
    let needed = packs(&stored);
    let image = Image::new(&[noise(77, 3 * CHUNK)]);
    run(&MemorySource::new(image.bytes), &stored.repository).unwrap();
    let all = packs(&stored).into_iter();
    let others: Vec<_> = all.filter(|pack| !needed.contains(pack)).collect();
    assert!(!others.is_empty());
    let mut disk = stored.disk(SECTOR);
    let root = stored.root.path().to_owned();
    disk.after_offline = Box::new(move || {
        for pack in &others {
            fs::remove_file(root.join(pack.to_string())).unwrap();
        }
    });

    stored.restore(&mut disk).unwrap();
}
