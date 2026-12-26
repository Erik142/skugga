//! Backing up images whose partitions are stored in full (image-backup FR-01, FR-12, BR-02).

#[path = "support/backup_content.rs"]
mod backup_content;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;

use skugga_engine::source::Provenance;
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use backup_content::{StoredStream, read_streams};
use images::{Image, SECTOR, noise};
use skugga_engine::Error;
use skugga_engine::backup::{BackupOptions, Control, backup};
use skugga_engine::image::ImageFile;
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_engine::source::{BlockSource, MemorySource};
use skugga_format::gpt::TableCopy;
use skugga_format::manifest::{Consistency, Encryption, FileSystem, SourceKind, StreamContent};
use skugga_format::region_map::Chunk;
use skugga_repo::cancel::CancelToken;
use skugga_repo::session::SessionOptions;
use skugga_repo::{CreateOptions, Repository};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;

fn new_repository() -> (TempDir, Repository) {
    let directory = TempDir::new().unwrap();
    let options = CreateOptions {
        chunk_size: CHUNK as u32,
        ..CreateOptions::default()
    };
    let repository = Repository::create(directory.path(), &options).unwrap();
    (directory, repository)
}

fn labelled(label: &str) -> BackupOptions {
    BackupOptions {
        label: label.into(),
        sector_size: None,
    }
}

fn run(
    source: &dyn BlockSource,
    repository: &Repository,
    options: &BackupOptions,
) -> Result<Report, Error> {
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    backup(source, repository, options, &control)
}

fn data_chunks(stored: &StoredStream) -> usize {
    let is_data = |chunk: &&Chunk| matches!(chunk, Chunk::Data(_));
    stored.chunks.iter().filter(is_data).count()
}

#[test]
fn zero_chunks_store_no_data() {
    let (_directory, repository) = new_repository();
    let image = Image::new(&[vec![0; 3 * CHUNK + SECTOR]]);

    let source = MemorySource::new(image.bytes);
    let report = run(&source, &repository, &labelled("zeros")).unwrap();

    assert_eq!(report.new_chunks, 0);
    let streams = read_streams(&repository, &report.backup_id);
    assert_eq!(streams[0].chunks, [Chunk::Zero; 4]);
    assert_eq!(report.used_bytes, streams[0].stream.len);
    // Nothing but the region map was stored.
    assert_eq!(report.new_raw_bytes, streams[0].map_bytes);
}

#[test]
fn backup_records_image_source() {
    let (_directory, repository) = new_repository();
    let sources = TempDir::new().unwrap();
    let lengths = [3 * CHUNK, CHUNK + 3 * SECTOR];
    let image = Image::new(&[noise(1, lengths[0]), noise(2, lengths[1])]);
    let path = sources.path().join("disk.img");
    fs::write(&path, &image.bytes).unwrap();

    let source = ImageFile::open(&path).unwrap();
    let report = run(&source, &repository, &labelled("my disk")).unwrap();

    let manifest = repository.manifest(&report.backup_id).unwrap();
    let content = manifest.content();
    assert_eq!(content.info.source, SourceKind::ImageFile);
    assert_eq!(content.info.label, "my disk");
    assert_eq!(content.info.host, "");
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    assert!(now.as_secs().abs_diff(content.info.created) < 600);
    assert_eq!(
        content.disk.total_sectors,
        (image.bytes.len() / SECTOR) as u64
    );
    for stream in &content.streams {
        assert_eq!(stream.consistency, Consistency::UnchangedFile);
    }

    let statistics = content.statistics.unwrap();
    assert_eq!(statistics.used, report.used_bytes);
    assert_eq!(statistics.new_raw, report.new_raw_bytes);
    assert_eq!(statistics.new_stored, report.new_stored_bytes);
    assert_eq!(
        u128::from(statistics.duration_ms),
        report.duration.as_millis()
    );

    let streams = read_streams(&repository, &report.backup_id);
    let map_bytes = streams.iter().map(|stored| stored.map_bytes).sum();
    assert_first_report(&report, (lengths[0] + lengths[1]) as u64, map_bytes);
}

/// The report of a first backup of `used` incompressible bytes in five chunks.
fn assert_first_report(report: &Report, used: u64, map_bytes: u64) {
    assert_eq!(report.used_bytes, used);
    assert_eq!((report.new_chunks, report.reused_chunks), (5, 0));
    assert_eq!(report.new_raw_bytes, used + map_bytes);
    assert!((used..=report.new_raw_bytes).contains(&report.new_stored_bytes));
    assert!(report.warnings.is_empty());
}

#[test]
fn unknown_partitions_read_back_equal_to_the_image() {
    // The last sector of the first one is the only one that is not zero after the first chunk.
    let mut sparse = vec![0; 5 * CHUNK + 3 * SECTOR];
    sparse[..CHUNK].copy_from_slice(&noise(1, CHUNK));
    *sparse.last_mut().unwrap() = 1;
    // A whole chunk whose last byte is the only one that is not zero.
    let mut late = noise(2, 3 * CHUNK);
    late[2 * CHUNK..].fill(0);
    *late.last_mut().unwrap() = 1;
    let contents = [sparse, late];
    let image = Image::new(&contents);
    let (_directory, repository) = new_repository();

    let source = MemorySource::new(image.bytes.clone());
    let report = run(&source, &repository, &labelled("")).unwrap();

    let streams = read_streams(&repository, &report.backup_id);
    assert_eq!(streams.len(), 2);
    for ((stored, range), number) in streams.iter().zip(&image.partitions).zip(1..) {
        assert!(stored.bytes == image.bytes[range.clone()], "{number}");
        let stream = &stored.stream;
        assert_eq!(stream.partition_number, number);
        assert_eq!(stream.content, StreamContent::AllSectors, "{number}");
        assert_eq!(stream.allocation_unit.bytes(), 4096, "{number}");
        assert_eq!(stream.encryption, Encryption::Unknown, "{number}");
        assert_eq!(stream.file_system, FileSystem::Unknown, "{number}");
    }
    assert_eq!([data_chunks(&streams[0]), data_chunks(&streams[1])], [2, 3]);
}

/// With chunks of 64 KiB, a region map covers 64 MiB.
#[test]
fn partition_of_several_regions_reads_back_equal() {
    let region = 1024 * CHUNK;
    let mut content = vec![0; region + CHUNK + SECTOR];
    for (seed, chunk) in [(1, 0), (2, 1023), (3, 1024)] {
        content[chunk * CHUNK..][..CHUNK].copy_from_slice(&noise(seed, CHUNK));
    }
    let image = Image::new(std::slice::from_ref(&content));
    let (_directory, repository) = new_repository();

    let source = MemorySource::new(image.bytes);
    let report = run(&source, &repository, &labelled("")).unwrap();

    let streams = read_streams(&repository, &report.backup_id);
    assert_eq!(streams[0].stream.map_ids.len(), 2);
    assert!(streams[0].bytes == content);
    assert_eq!(report.new_chunks, 3);
}

#[test]
fn device_or_directory_is_no_image() {
    let directory = TempDir::new().unwrap();
    let mut not_regular = vec![directory.path()];
    if cfg!(unix) {
        not_regular.push(Path::new("/dev/null"));
    }
    for path in not_regular {
        let result = ImageFile::open(path);
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{path:?}: {result:?}"
        );
    }

    let result = ImageFile::open(&directory.path().join("absent.img"));
    assert!(
        matches!(&result, Err(Error::Source { offset: 0, source })
            if source.kind() == io::ErrorKind::NotFound),
        "{result:?}"
    );
}

/// Another session holds the writer lock, so a call that tried to take it would get `Locked`.
#[test]
fn refused_input_takes_no_writer_lock() {
    let (_directory, repository) = new_repository();
    let _session = repository
        .start_session(&SessionOptions::default())
        .unwrap();
    let intact = Image::new(&[vec![0; CHUNK]]).bytes;
    let mut damaged = intact.clone();
    damaged[SECTOR + 60] ^= 1;
    let intact = MemorySource::new(intact);

    let refused = run(
        &MemorySource::new(damaged),
        &repository,
        &labelled("damaged"),
    );
    assert!(
        matches!(
            refused,
            Err(Error::InvalidTable {
                table: TableCopy::Primary,
                ..
            })
        ),
        "{refused:?}"
    );

    let too_long = run(&intact, &repository, &labelled(&"x".repeat(1025)));
    assert!(
        matches!(too_long, Err(Error::InvalidArgument { .. })),
        "{too_long:?}"
    );

    let longest = run(&intact, &repository, &labelled(&"x".repeat(1024)));
    assert!(matches!(longest, Err(Error::Locked)), "{longest:?}");
}

struct Changing(MemorySource);

impl BlockSource for Changing {
    fn size(&self) -> u64 {
        self.0.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.0.read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        Err(io::Error::other("changed"))
    }

    fn provenance(&self) -> Provenance {
        self.0.provenance()
    }

    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        self.0.expect_outside(repository)
    }
}

#[test]
fn source_that_reports_a_change_gives_no_backup() {
    let (_directory, repository) = new_repository();
    let source = Changing(MemorySource::new(Image::new(&[noise(1, CHUNK)]).bytes));

    let result = run(&source, &repository, &labelled(""));

    assert!(
        matches!(result, Err(Error::Source { offset: 0, .. })),
        "{result:?}"
    );
    let list = repository.backups().unwrap();
    assert!(list.valid.is_empty() && list.damaged.is_empty());
}
