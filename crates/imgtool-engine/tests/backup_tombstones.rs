//! Backups while the repository has tombstones (repository-maintenance FR-09, FR-29).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-repo/tests/common/fault_storage.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fault_storage;
#[path = "../../imgtool-repo/tests/common/fixture.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fixture;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;

use std::num::NonZeroUsize;
use std::path::Path;

use fault_storage::{FaultStorage, Faults, Op};
use fixture::{copies_of, damage_copy, data_id, flip, write_file};
use images::{Image, noise};
use imgtool_engine::Error;
use imgtool_engine::backup::{Backup, BackupOptions, Control};
use imgtool_engine::progress::Progress;
use imgtool_engine::report::{Report, Warning};
use imgtool_engine::source::MemorySource;
#[cfg(unix)]
use imgtool_engine::target_file::{Existing, TargetFile};
use imgtool_format::header::ObjectId;
use imgtool_format::tombstone::Tombstone;
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::ObjectName;
#[cfg(unix)]
use restored_image::assert_same_image;
#[cfg(unix)]
use stored_backup::restore_run::restore_quietly;
use stored_backup::{CHUNK, StoredBackup};

const CHUNKS: usize = 6;
const TOMBSTONE_ID: ObjectId = ObjectId::from_bytes([7; 16]);
const TOMBSTONE: ObjectName = ObjectName::Tombstone(TOMBSTONE_ID);

fn source() -> Image {
    Image::new(&[noise(1, CHUNKS * CHUNK)])
}

/// A chunk of the partition of [`source`].
fn chunk(number: usize) -> Vec<u8> {
    noise(1, CHUNKS * CHUNK)[number * CHUNK..][..CHUNK].to_vec()
}

fn open_logged(root: &Path) -> (Repository, Faults) {
    let storage = FaultStorage::new(root);
    let faults = storage.faults();
    (Repository::open_in(Box::new(storage)).unwrap(), faults)
}

fn write_tombstone(stored: &StoredBackup, packs: Vec<ObjectId>) {
    let id = stored.repository.id();
    let tombstone = Tombstone::new(id, TOMBSTONE_ID, packs).unwrap();
    write_file(stored.root.path(), TOMBSTONE, &tombstone.encode());
}

fn back_up(repository: &Repository, workers: usize) -> Result<Report, Error> {
    let backup = Backup {
        source: &MemorySource::new(source().bytes),
        repository,
        options: &BackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
    };
    backup.run(NonZeroUsize::new(workers).unwrap())
}

#[cfg(unix)]
fn restore(repository: &Repository, stored: &StoredBackup, id: &ObjectId) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("restored.img");
    let mut target = TargetFile::open(&path, stored.root.path(), Existing::Refuse).unwrap();
    restore_quietly(repository, id, &mut target).unwrap();
    drop(target);
    std::fs::read(path).unwrap()
}

#[test]
fn damaged_chunk_is_stored_again_while_a_tombstone_is_unusable() {
    for (workers, unreadable) in [(1, false), (4, false), (4, true)] {
        let stored = StoredBackup::of(source());
        let root = stored.root.path();
        damage_copy(root, &copies_of(root, data_id(&chunk(2)))[0]);
        write_tombstone(&stored, vec![]);
        let (repository, faults) = open_logged(root);
        if unreadable {
            faults.fail_reads_of(TOMBSTONE);
        } else {
            flip(root, TOMBSTONE, 70);
        }

        let report = back_up(&repository, workers).unwrap();

        assert_eq!(report.new_chunks, 1);
        assert_eq!(report.reused_chunks, CHUNKS as u64 - 1);
        let warning = Warning::UnusableTombstone { file: TOMBSTONE };
        assert_eq!(report.warnings, [warning]);
        // Restore needs Unix; the rest is checked everywhere.
        #[cfg(unix)]
        {
            let restored = restore(&repository, &stored, &report.backup_id);
            assert_same_image(&restored, &stored.image, "after the backup");
        }
    }
}

#[test]
fn chunks_in_a_retired_pack_are_new_but_can_be_restored() {
    let stored = StoredBackup::of(source());
    let root = stored.root.path();
    let ObjectName::Pack(pack) = copies_of(root, data_id(&chunk(0)))[0].0 else {
        unreachable!()
    };
    write_tombstone(&stored, vec![pack]);
    let (repository, faults) = open_logged(root);

    #[cfg(unix)]
    {
        let restored = restore(&repository, &stored, &stored.id);
        assert_same_image(&restored, &stored.image, "from the retired pack");
    }
    let is_len = |op: &Op| matches!(op, Op::Len(ObjectName::Pack(_)));
    assert!(!faults.log().iter().any(is_len));

    let report = back_up(&repository, 4).unwrap();
    // All chunks are in one pack.
    assert_eq!(
        (report.new_chunks, report.reused_chunks),
        (CHUNKS as u64, 0)
    );
    assert_eq!(report.warnings, []);
}

/// Several workers ask at the same time. The one that fails first ends the session, and its error
/// must not be hidden by those of the others.
#[test]
fn storage_that_disappears_during_a_check_is_the_error() {
    let stored = StoredBackup::of(source());
    let root = stored.root.path();
    write_tombstone(&stored, vec![]);
    flip(root, TOMBSTONE, 70);
    let is_pack_read = |op: &Op| matches!(op, Op::OpenRead(ObjectName::Pack(_)));
    for workers in [1, 4] {
        for read_before in 0..CHUNKS {
            let (repository, faults) = open_logged(root);
            // Starting the session takes the same steps every time.
            let session = repository.start_session(&Default::default()).unwrap();
            drop(session);
            let opened = faults.log().len();
            assert!(!faults.log().iter().any(is_pack_read));
            let (repository, faults) = open_logged(root);
            // Each check opens a pack and reads from it.
            faults.stop_after(opened + 2 * read_before + 1);

            let result = back_up(&repository, workers);

            let case = format!("{workers} workers, {read_before} checks: {result:?}");
            assert!(matches!(result, Err(Error::Storage { .. })), "{case}");
            assert!(faults.log().iter().any(is_pack_read), "{case}");
            let is_write = |op: &Op| matches!(op, Op::CreateTmp(_));
            assert!(!faults.log().iter().any(is_write), "{case}");
        }
    }
    assert_eq!(stored.repository.backups().unwrap().valid.len(), 1);
}
