//! Images that are refused (image-backup FR-09).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/ntfs_builder.rs"]
mod ntfs_builder;

use backup_run::{new_repository, run};
use images::{Image, noise};
use imgtool_engine::Error;
use imgtool_engine::source::MemorySource;
use imgtool_repo::session::SessionOptions;
use imgtool_repo::storage::{LocalStorage, ObjectKind, Storage};

const CHUNK: usize = 64 << 10;

fn bitlocker() -> Vec<u8> {
    let mut content = noise(9, CHUNK);
    content[..512].copy_from_slice(&ntfs_builder::Boot::DEFAULT.build());
    content[3..11].copy_from_slice(b"-FVE-FS-");
    content
}

#[test]
fn encrypted_partition_is_refused() {
    let plain = || noise(1, 2 * CHUNK);
    for (contents, number) in [
        (vec![bitlocker(), plain()], 1),
        (vec![plain(), plain(), bitlocker()], 3),
    ] {
        let source = MemorySource::new(Image::new(&contents).bytes);
        let (directory, repository) = new_repository(CHUNK);

        let result = run(&source, &repository);

        assert!(
            matches!(result, Err(Error::EncryptedVolume { partition }) if partition == number),
            "{number}: {result:?}"
        );
        let storage = LocalStorage::new(directory.path());
        assert_eq!(storage.list(ObjectKind::Pack).unwrap().len(), 0, "{number}");
        assert_eq!(storage.list(ObjectKind::Tmp).unwrap().len(), 0, "{number}");

        // A session would be refused while this one holds the writer lock.
        let _session = repository
            .start_session(&SessionOptions::default())
            .unwrap();
        let result = run(&source, &repository);
        assert!(
            matches!(result, Err(Error::EncryptedVolume { .. })),
            "{number}: {result:?}"
        );
    }
}
