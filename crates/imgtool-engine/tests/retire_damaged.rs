//! What is damaged is stored again by the next backup after `verify --retire-damaged`
//! (repository-maintenance FR-08, FR-09).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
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

#[cfg(unix)]
use std::fs;

use fixture::{copies_of, create, damage_copy, data_id};
use images::{Image, noise};
use imgtool_engine::source::MemorySource;
#[cfg(unix)]
use imgtool_engine::target_file::Existing;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::verify::VerifyOptions;
#[cfg(unix)]
use restored_image::assert_same_image;
#[cfg(unix)]
use stored_backup::restore_run::restore_quietly;
use stored_backup::{CHUNK, StoredBackup};

const CHUNKS: usize = 4;

fn image() -> Image {
    Image::new(&[noise(1, CHUNKS * CHUNK)])
}

#[test]
fn retired_damage_is_stored_again() {
    let root = tempfile::tempdir().unwrap();
    // One blob in each pack.
    let repository = create(root.path(), 0);
    let stored = StoredBackup::first_in((root, repository), image());
    let (root, repository) = (stored.root.path(), &stored.repository);
    let id = data_id(&noise(1, CHUNKS * CHUNK)[2 * CHUNK..][..CHUNK]);
    damage_copy(root, &copies_of(root, id)[0]);
    let source = MemorySource::new(image().bytes);
    let cancel = CancelToken::default();
    // Without a tombstone, the damage would stay.
    assert_eq!(backup_run::run(&source, repository).unwrap().new_chunks, 0);

    let report = repository.retire_damaged(&cancel).unwrap();
    assert_eq!(report.retired.len(), 1);
    let new = backup_run::run(&source, repository).unwrap();

    assert_eq!((new.new_chunks, new.reused_chunks), (1, CHUNKS as u64 - 1));
    assert_eq!(new.warnings, []);
    assert_eq!(copies_of(root, id).len(), 2);
    // Restore needs Unix; the rest is checked everywhere.
    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        for backup in [stored.id, new.backup_id] {
            let path = dir.path().join(format!("{backup}.img"));
            let mut target = stored.open(&path, Existing::Refuse).unwrap();
            restore_quietly(repository, &backup, &mut target).unwrap();
            drop(target);
            assert_same_image(&fs::read(path).unwrap(), &stored.image, "restored");
        }
    }
    let verified = repository
        .verify(&VerifyOptions::default(), &cancel)
        .unwrap();
    assert!(!verified.findings.iter().any(|finding| finding.is_damage));
}
