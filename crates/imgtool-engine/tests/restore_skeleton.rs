//! Restoring a backup to a new image file (image-restore FR-01 to FR-04, FR-14).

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
#[path = "support/restore_run.rs"]
mod restore_run;
#[path = "support/restored_image.rs"]
mod restored_image;

use std::fs;
use std::io;
use std::path::Path;

use backup_run::{new_repository, run};
use images::{Image, SECTOR, noise};
use imgtool_engine::Error;
use imgtool_engine::report::UnstoredPartition;
use imgtool_engine::restore::restore;
use imgtool_engine::source::MemorySource;
use imgtool_engine::target::BlockTarget;
use imgtool_engine::target_file::{Existing, TargetFile};
use imgtool_format::blob::BlobType;
use imgtool_format::config::ChunkSize;
use imgtool_format::header::ObjectId;
use imgtool_format::manifest::Manifest;
use imgtool_format::region_map::{Chunk, RegionMap};
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::error::MissingObject;
use imgtool_repo::session::SessionOptions;
use imgtool_repo::storage::ObjectName;
use restore_run::restore_to;
use restored_image::{Held, assert_same_image, expected};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
/// Bytes of both partition tables.
const TABLES: u64 = (34 + 33) * SECTOR as u64;

// In the byte order of a partition table.
const EFI: [u8; 16] = *b"\x28\x73\x2A\xC1\x1F\xF8\xD2\x11\xBA\x4B\x00\xA0\xC9\x3E\xC9\x3B";
const RESERVED: [u8; 16] = *b"\x16\xE3\xC9\xE3\x5C\x0B\xB8\x4D\x81\x7D\xF9\x2D\xF0\x02\x15\xAE";
const BASIC_DATA: [u8; 16] = *b"\xA2\xA0\xD0\xEB\xE5\xB9\x33\x44\x87\xC0\x68\xB6\xB7\x26\x99\xC7";

fn fixture(file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/ntfs")
        .join(file);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The volume of a fixture, and which clusters the ntfs tools call used. The others are filled
/// with bytes that must not be restored.
fn fixture_volume(name: &str) -> (Vec<u8>, Held) {
    let mut volume = zstd::decode_all(&fixture(&format!("{name}.img.zst"))[..]).unwrap();
    let bitmap = fixture(&format!("{name}.bitmap"));
    let record = String::from_utf8(fixture(&format!("{name}.txt"))).unwrap();
    let recorded = |key: &str| -> usize {
        let mut lines = record.lines();
        let value = lines.find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
        value.unwrap().parse().unwrap()
    };
    let size = recorded("cluster_size");
    let clusters = recorded("cluster_count");

    // The backup boot sector follows the last cluster.
    let is_used = |unit| unit >= clusters || bitmap[unit / 8] >> (unit % 8) & 1 != 0;
    let used: Vec<_> = (0..volume.len().div_ceil(size)).map(is_used).collect();
    let units = volume.chunks_mut(size).zip(&used);
    for (unit, _) in units.filter(|(_, used)| !**used) {
        unit.fill(0xDB);
    }
    (volume, Held::Units { size, used })
}

#[test]
fn restored_image_equals_source() {
    for name in [
        "f1-clusters-512",
        "f2-clusters-4k",
        "f3-clusters-64k",
        "f4-fragmented",
        "f5-full",
        "f6-compressed",
    ] {
        let (volume, units) = fixture_volume(name);
        let parts = [
            (EFI, noise(1, 2 * CHUNK + 5 * SECTOR)),
            (RESERVED, noise(2, CHUNK)),
            (BASIC_DATA, volume),
        ];
        let image = Image::with_types(SECTOR, &parts);
        let expected = expected(&image, SECTOR, &[Held::All, Held::Nothing, units]);
        let (directory, repository) = new_repository(CHUNK);
        let backup = run(&MemorySource::new(image.bytes), &repository).unwrap();
        let targets = TempDir::new().unwrap();
        let path = targets.path().join("restored.img");

        let report = restore_to(&path, directory.path(), &repository, &backup.backup_id).unwrap();

        assert_same_image(&fs::read(&path).unwrap(), &expected, name);
        let reserved = UnstoredPartition {
            number: 2,
            name: "partition 2".into(),
        };
        assert_eq!(report.unstored, [reserved], "{name}");
    }
}

/// With chunks of 64 KiB, a region map covers 64 MiB. Only the chunks with content are written.
#[test]
fn partition_of_several_regions_is_restored() {
    let mut content = vec![0; 1025 * CHUNK + SECTOR];
    for (seed, chunk) in [(1, 0), (2, 1023), (3, 1024)] {
        content[chunk * CHUNK..][..CHUNK].copy_from_slice(&noise(seed, CHUNK));
    }
    let image = Image::new(&[content]);
    let expected = expected(&image, SECTOR, &[Held::All]);
    let (directory, repository) = new_repository(CHUNK);
    let backup = run(&MemorySource::new(image.bytes), &repository).unwrap();
    let targets = TempDir::new().unwrap();
    let path = targets.path().join("restored.img");

    let report = restore_to(&path, directory.path(), &repository, &backup.backup_id).unwrap();

    assert_same_image(&fs::read(&path).unwrap(), &expected, "restored");
    assert_eq!(report.written_bytes, 3 * CHUNK as u64 + TABLES);
    assert_eq!(report.unstored, []);
}

#[test]
fn unknown_backup_creates_no_target() {
    let (directory, repository) = new_repository(CHUNK);
    let targets = TempDir::new().unwrap();
    let path = targets.path().join("restored.img");
    let id = ObjectId::from_bytes([7; 16]);

    let result = restore_to(&path, directory.path(), &repository, &id);

    let manifest = MissingObject::File(ObjectName::Manifest(id));
    assert!(
        matches!(&result, Err(Error::Missing { object }) if *object == manifest),
        "{result:?}"
    );
    assert!(!path.exists());
}

#[test]
fn existing_file_is_refused_and_unchanged() {
    let (directory, repository) = new_repository(CHUNK);
    let image = Image::new(&[noise(1, CHUNK)]);
    let backup = run(&MemorySource::new(image.bytes), &repository).unwrap();
    let targets = TempDir::new().unwrap();
    let path = targets.path().join("restored.img");
    let mut opened_before = TargetFile::open(&path, directory.path(), Existing::Overwrite).unwrap();
    assert!(!path.exists());
    fs::write(&path, "precious").unwrap();

    let results = [
        restore_to(&path, directory.path(), &repository, &backup.backup_id),
        // The file appeared after the first look at the path.
        restore(&repository, &backup.backup_id, &mut opened_before),
    ];

    for result in results {
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{result:?}"
        );
    }
    assert_eq!(fs::read(&path).unwrap(), b"precious");
}

const FORGED: ObjectId = ObjectId::from_bytes([0xF0; 16]);

/// Adds the backup [`FORGED`]: a copy of another one, in which a chunk of the first partition
/// refers to a blob with this content. A session refuses to commit it, so the manifest is
/// written directly.
fn forge_chunk(at: &TempDir, repository: &Repository, original: &ObjectId, forged: (usize, &[u8])) {
    let (slot, content) = forged;
    let chunk_size = ChunkSize::new(repository.chunk_size()).unwrap();
    let mut manifest = repository.manifest(original).unwrap().content().clone();
    let shape = manifest.streams[0].region_shape(0, chunk_size).unwrap();
    let map = repository.reader().unwrap();
    let map = map.read_blob(&manifest.streams[0].map_ids[0]).unwrap();
    let map = RegionMap::parse(&map, &shape).unwrap();

    let cancel = CancelToken::default();
    let options = SessionOptions::default();
    let mut session = repository.start_session(&options).unwrap();
    let mut chunks = map.chunks().to_vec();
    chunks[slot] = Chunk::Data(session.put(BlobType::Data, content, &cancel).unwrap());
    let map = RegionMap::new(&shape, chunks, map.used().to_vec()).unwrap();
    let map_id = session.put(BlobType::Map, &map.encode(), &cancel).unwrap();
    // Publishes the blobs.
    session.commit(manifest.clone(), &cancel).unwrap();

    manifest.streams[0].map_ids[0] = map_id;
    let manifest = Manifest::new(repository.id(), FORGED, manifest, chunk_size).unwrap();
    let path = at.path().join(ObjectName::Manifest(FORGED).to_string());
    fs::write(path, manifest.encode()).unwrap();
}

#[test]
fn chunk_of_another_length_is_never_written() {
    let content = noise(1, CHUNK + 3 * SECTOR);
    // Position of the chunk, and a length that is not that of the chunk.
    for (slot, len) in [(0, CHUNK - SECTOR), (1, 2 * SECTOR), (1, 4 * SECTOR)] {
        let case = format!("chunk {slot} with {len} bytes");
        let image = Image::new(&[content.clone(), noise(2, CHUNK)]);
        let start = image.partitions[0].start;
        let mut expected = vec![0; image.bytes.len()];
        // What precedes the chunk was written before.
        expected[start..][..slot * CHUNK].copy_from_slice(&content[..slot * CHUNK]);
        let (directory, repository) = new_repository(CHUNK);
        let backup = run(&MemorySource::new(image.bytes), &repository).unwrap();
        let forged = (slot, &noise(3, len)[..]);
        forge_chunk(&directory, &repository, &backup.backup_id, forged);
        let targets = TempDir::new().unwrap();
        let path = targets.path().join("restored.img");

        let result = restore_to(&path, directory.path(), &repository, &FORGED);

        let Err(Error::IncompleteTarget { source }) = &result else {
            panic!("{case}: {result:?}");
        };
        let manifest = ObjectName::Manifest(FORGED);
        assert!(
            matches!(**source, Error::Corrupt { object, .. } if object == manifest),
            "{case}: {source:?}"
        );
        assert_same_image(&fs::read(&path).unwrap(), &expected, &case);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Operation {
    Discard,
    SetLen(u64),
    Write(u64),
    Flush,
}

/// Keeps the operations and no content.
#[derive(Default)]
struct Recording(Vec<Operation>);

impl BlockTarget for Recording {
    fn discard(&mut self) -> Result<(), Error> {
        self.0.push(Operation::Discard);
        Ok(())
    }

    fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.0.push(Operation::SetLen(len));
        Ok(())
    }

    fn write_at(&mut self, offset: u64, _: &[u8]) -> io::Result<()> {
        self.0.push(Operation::Write(offset));
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.push(Operation::Flush);
        Ok(())
    }
}

#[test]
fn tables_are_written_last() {
    let image = Image::new(&[noise(1, 2 * CHUNK)]);
    let len = image.bytes.len() as u64;
    let start = image.partitions[0].start as u64;
    let (_directory, repository) = new_repository(CHUNK);
    let backup = run(&MemorySource::new(image.bytes), &repository).unwrap();
    let mut target = Recording::default();

    restore(&repository, &backup.backup_id, &mut target).unwrap();

    let operations = [
        Operation::Discard,
        Operation::SetLen(len),
        Operation::Write(start),
        Operation::Write(start + CHUNK as u64),
        Operation::Flush,
        // The backup table, then the primary one.
        Operation::Write(len - 33 * SECTOR as u64),
        Operation::Write(0),
        Operation::Flush,
    ];
    assert_eq!(target.0, operations);
}
