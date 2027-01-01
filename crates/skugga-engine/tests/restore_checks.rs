//! What is checked before a restore modifies its target (image-restore FR-06, FR-07, FR-12,
//! FR-22).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-repo/tests/common/fixture.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fixture;
#[path = "support/forged.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod forged;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use fixture::packs;
use forged::{FORGED, forge_chunk, store};
use images::noise;
use skugga_engine::Error;
use skugga_engine::target_file::Existing;
use skugga_format::blob::{BlobId, BlobType};
use skugga_format::config::ChunkSize;
use skugga_format::header::{self, HEADER_LEN, ObjectId, TRAILER_LEN};
use skugga_format::manifest::{Manifest, OmitReason, OmittedRange, OmittedRanges, StreamContent};
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::MissingObject;
use skugga_repo::storage::{LocalStorage, LockMode, LockName, ObjectKind, ObjectName, Storage};
use skugga_repo::verify::{DamagedObject, VerifyOptions};
use stored_backup::{CHUNK, StoredBackup};
use tempfile::TempDir;

const OLD: &[u8] = b"precious";

/// An existing target and the path of an absent one.
struct Targets {
    directory: TempDir,
    old: PathBuf,
    modified: SystemTime,
}

impl Targets {
    fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let old = directory.path().join("old");
        fs::write(&old, OLD).unwrap();
        // So long ago that a write would show.
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        let file = File::options().write(true).open(&old).unwrap();
        file.set_modified(modified).unwrap();
        Self {
            directory,
            old,
            modified,
        }
    }

    /// Restores with overwriting to both, and checks that neither was modified. Returns the
    /// errors.
    fn restore(&self, backup: &StoredBackup) -> [Error; 2] {
        let absent = self.directory.path().join("absent");
        let errors =
            [&self.old, &absent].map(|path| backup.restore(path, Existing::Overwrite).unwrap_err());
        assert!(fs::read(&self.old).unwrap() == OLD, "changed");
        let modified = fs::metadata(&self.old).unwrap().modified().unwrap();
        assert_eq!(modified, self.modified);
        assert!(!absent.exists());
        errors
    }
}

#[test]
fn contradicting_manifest_leaves_target_untouched() {
    let backup = StoredBackup::new();
    let manifest = backup.repository.manifest(&backup.id).unwrap();
    let stream = &manifest.content().streams[0];
    // The order of these fields tells the stream from the entry in the partition tables.
    let position = [stream.attributes, stream.first_lba].map(u64::to_le_bytes);
    let position = position.concat();
    let mut file = manifest.encode();
    file.truncate(file.len() - TRAILER_LEN);
    let mut matches = file.windows(16).enumerate();
    let (at, _) = matches.find(|(_, bytes)| *bytes == position).unwrap();
    // There is a gap after the partition, so this breaks no other rule.
    file[at + 8..at + 16].copy_from_slice(&(stream.first_lba + 1).to_le_bytes());
    header::seal(&mut file);
    let name = ObjectName::Manifest(backup.id);
    fs::write(backup.root.path().join(name.to_string()), file).unwrap();

    for error in Targets::new().restore(&backup) {
        assert!(
            matches!(&error, Error::Corrupt { object, detail }
                if *object == name && *detail == "first LBA differs from the partition table"),
            "{error:?}"
        );
    }
}

/// The only pack of a [`StoredBackup`].
fn only_pack(root: &Path) -> ObjectName {
    let packs = LocalStorage::new(root).list(ObjectKind::Pack).unwrap();
    let [pack] = &packs[..] else {
        panic!("{packs:?}");
    };
    pack.name
}

/// What an error says is damaged or missing.
#[derive(Debug, PartialEq, Eq)]
enum Named {
    Corrupt(ObjectName),
    Missing(MissingObject),
}

const NEVER_STORED: BlobId = BlobId::from_bytes([0xAB; 32]);

/// Damages a backup and returns what the error must name.
type Damage = fn(&mut StoredBackup) -> Named;

fn delete_pack(backup: &mut StoredBackup) -> Named {
    let pack = only_pack(backup.root.path());
    fs::remove_file(backup.root.path().join(pack.to_string())).unwrap();
    Named::Missing(MissingObject::File(pack))
}

fn truncate_pack(backup: &mut StoredBackup) -> Named {
    let pack = only_pack(backup.root.path());
    let path = backup.root.path().join(pack.to_string());
    let bytes = fs::read(&path).unwrap();
    fs::write(path, &bytes[..bytes.len() - 1]).unwrap();
    Named::Corrupt(pack)
}

fn damage_map(backup: &mut StoredBackup) -> Named {
    let root = backup.root.path();
    let pack = only_pack(root);
    let entries = packs(root).remove(0).1;
    let is_map = |blob_type| blob_type == BlobType::Map;
    let map = entries.iter().find(|entry| is_map(entry.info.blob_type));
    let map = map.unwrap();
    let path = root.join(pack.to_string());
    let mut bytes = fs::read(&path).unwrap();
    let end = map.offset as usize + map.info.record_len() as usize;
    // Before the padding of the record, which has at most 7 bytes.
    bytes[end - 8] ^= 1;
    fs::write(path, bytes).unwrap();
    Named::Corrupt(pack)
}

fn refer_to_unknown_blob(backup: &mut StoredBackup) -> Named {
    let blob = (1, NEVER_STORED);
    forge_chunk(backup.root.path(), &backup.repository, &backup.id, blob);
    backup.id = FORGED;
    Named::Missing(MissingObject::Blob(NEVER_STORED))
}

fn refer_to_short_blob(backup: &mut StoredBackup) -> Named {
    let StoredBackup {
        root,
        repository,
        id,
        ..
    } = &*backup;
    let earlier = only_pack(root.path());
    let content = noise(3, (64 << 10) - 512);
    let blob = store(repository, id, BlobType::Data, &content);
    let packs = LocalStorage::new(root.path()).list(ObjectKind::Pack);
    let mut packs = packs.unwrap().into_iter().map(|pack| pack.name);
    let pack = packs.find(|name| *name != earlier).unwrap();
    forge_chunk(root.path(), repository, id, (1, blob));
    backup.id = FORGED;
    Named::Corrupt(pack)
}

#[test]
fn missing_data_leaves_target_untouched() {
    let cases: [(&str, Damage); 5] = [
        ("deleted pack", delete_pack),
        ("truncated pack", truncate_pack),
        ("damaged map", damage_map),
        ("unknown blob", refer_to_unknown_blob),
        ("short blob", refer_to_short_blob),
    ];
    for (case, damage) in cases {
        let mut backup = StoredBackup::new();
        let expected = damage(&mut backup);

        for error in Targets::new().restore(&backup) {
            let named = match error {
                Error::Corrupt { object, .. } => Named::Corrupt(object),
                Error::Missing { object } => Named::Missing(object),
                other => panic!("{case}: {other:?}"),
            };
            assert_eq!(named, expected, "{case}");
        }
    }
}

#[test]
fn volume_backup_is_refused() {
    let backup = StoredBackup::new();
    let name = ObjectName::Manifest(backup.id);
    let path = backup.root.path().join(name.to_string());
    let mut file = fs::read(&path).unwrap();
    file.truncate(file.len() - TRAILER_LEN);
    // The source kind, which follows the headers of the file and of its first section, and the
    // creation time.
    file[HEADER_LEN + 16 + 8] = 2;
    for minor in [0, 1] {
        file[10] = minor;
        let mut file = file.clone();
        header::seal(&mut file);
        fs::write(&path, file).unwrap();
        for error in Targets::new().restore(&backup) {
            let is_expected = match minor {
                0 => matches!(error, Error::Corrupt { object, .. } if object == name),
                _ => matches!(error, Error::UnsupportedFormat { .. }),
            };
            assert!(is_expected, "minor version {minor}: {error:?}");
        }
    }
}

#[test]
fn locked_repository_leaves_target_untouched() {
    let backup = StoredBackup::new();
    let storage = LocalStorage::new(backup.root.path());
    let lock = storage.lock(LockName::Readers, LockMode::Exclusive);
    let _pruning = lock.unwrap().unwrap();

    for error in Targets::new().restore(&backup) {
        assert!(matches!(error, Error::Locked), "{error:?}");
    }
}

const USED_BUT_OMITTED: &str = "region map marks an omitted range as used";

/// Adds a backup of the same content as `backup`, stored by used units, all of which are used.
fn add_with_omitted(backup: &StoredBackup, id: ObjectId, ranges: Vec<OmittedRange>) {
    let repository = &backup.repository;
    let mut content = repository.manifest(&backup.id).unwrap().content().clone();
    content.streams[0].content = StreamContent::UsedUnits;
    if !ranges.is_empty() {
        content.omitted = vec![OmittedRanges {
            stream_index: content.streams[0].index,
            ranges,
        }];
    }
    let chunk_size = ChunkSize::new(repository.chunk_size()).unwrap();
    let manifest = Manifest::new(repository.id(), id, content, chunk_size).unwrap();
    fixture::write_file(
        backup.root.path(),
        ObjectName::Manifest(id),
        &manifest.encode(),
    );
}

/// format-freeze AC-02.
#[test]
fn omitted_units_must_be_unused() {
    let mut backup = StoredBackup::new();
    // Refers to the same map, and is checked first.
    let valid = ObjectId::from_bytes([0; 16]);
    add_with_omitted(&backup, valid, vec![]);
    // The last unit of the stream.
    let range = OmittedRange {
        offset: 2 * CHUNK as u64 - 4096,
        len: 4096,
        reason: OmitReason::PageFile,
    };
    add_with_omitted(&backup, FORGED, vec![range]);
    let name = ObjectName::Manifest(FORGED);

    let cancel = CancelToken::default();
    let report = backup.repository.verify(&VerifyOptions::default(), &cancel);
    let findings = report.unwrap().findings;
    let [finding] = &findings[..] else {
        panic!("{findings:?}");
    };
    assert_eq!(finding.object, DamagedObject::File(name));
    assert_eq!(finding.backups, [FORGED]);
    assert!(
        matches!(finding.error, skugga_repo::Error::Corrupt { object, detail }
            if object == name && detail == USED_BUT_OMITTED),
        "{finding:?}"
    );

    let pruned = backup.repository.prune(&cancel);
    let object = MissingObject::File(name);
    assert!(
        matches!(&pruned, Err(skugga_repo::Error::PruneStopped { object: found, .. })
            if *found == object),
        "{pruned:?}"
    );

    backup.id = FORGED;
    for error in Targets::new().restore(&backup) {
        assert!(
            matches!(&error, Error::Corrupt { object, detail }
                if *object == name && *detail == USED_BUT_OMITTED),
            "{error:?}"
        );
    }
}
