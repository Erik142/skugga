//! Backs up an image into a new repository, and sources that misbehave or keep a record.

use skugga_engine::source::Provenance;
use std::io;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use skugga_engine::Error;
use skugga_engine::backup::{Backup, BackupOptions, Control};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_engine::source::{BlockSource, MemorySource};
use skugga_repo::cancel::CancelToken;
use skugga_repo::{CreateOptions, Repository};
use tempfile::TempDir;

use crate::backup_content::{StoredStream, read_streams};

pub fn new_repository(chunk_size: usize) -> (TempDir, Repository) {
    new_repository_with(chunk_size, CreateOptions::default().target_pack_size)
}

/// A pack is closed once it has `pack_size` bytes.
pub fn new_repository_with(chunk_size: usize, pack_size: u32) -> (TempDir, Repository) {
    let directory = TempDir::new().unwrap();
    let options = CreateOptions {
        chunk_size: chunk_size as u32,
        target_pack_size: pack_size,
        ..CreateOptions::default()
    };
    let repository = Repository::create(directory.path(), &options).unwrap();
    (directory, repository)
}

pub fn run(source: &dyn BlockSource, repository: &Repository) -> Result<Report, Error> {
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    run_with(source, repository, &control)
}

pub fn run_with(
    source: &dyn BlockSource,
    repository: &Repository,
    control: &Control<'_>,
) -> Result<Report, Error> {
    let backup = Backup {
        source,
        repository,
        options: &BackupOptions::default(),
        control,
    };
    backup.run(NonZeroUsize::new(4).unwrap())
}

/// Returns the report and what the backup holds. Its statistics equal the report.
pub fn back_up(source: &dyn BlockSource, chunk_size: usize) -> (Report, Vec<StoredStream>) {
    let (_directory, repository) = new_repository(chunk_size);
    let report = run(source, &repository).unwrap();
    let manifest = repository.manifest(&report.backup_id).unwrap();
    let statistics = manifest.content().statistics.unwrap();
    assert_eq!(statistics.used, report.used_bytes);
    let streams = read_streams(&repository, &report.backup_id);
    (report, streams)
}

/// Keeps the range of every read.
pub struct Recording {
    inner: MemorySource,
    pub reads: Mutex<Vec<Range<usize>>>,
}

impl Recording {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self {
            inner: MemorySource::new(bytes),
            reads: Mutex::default(),
        }
    }
}

impl BlockSource for Recording {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let start = offset as usize;
        self.reads.lock().unwrap().push(start..start + buf.len());
        self.inner.read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        self.inner.check_unchanged()
    }

    fn provenance(&self) -> Provenance {
        self.inner.provenance()
    }

    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        self.inner.expect_outside(repository)
    }
}

/// Fails the reads that start at a position.
pub struct FailingAt(pub u64, pub MemorySource);

impl BlockSource for FailingAt {
    fn size(&self) -> u64 {
        self.1.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset == self.0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.1.read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        Provenance::IMAGE_FILE
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }
}

/// Has the content of another image after a number of reads, and then says that it changed.
pub struct Replaced {
    images: [MemorySource; 2],
    /// How many reads get the first image.
    unchanged_reads: usize,
    reads: AtomicUsize,
}

impl Replaced {
    pub fn new(images: [Vec<u8>; 2], reads: usize) -> Self {
        Self {
            images: images.map(MemorySource::new),
            unchanged_reads: reads,
            reads: AtomicUsize::new(0),
        }
    }
}

impl BlockSource for Replaced {
    fn size(&self) -> u64 {
        self.images[0].size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let earlier_reads = self.reads.fetch_add(1, Ordering::SeqCst);
        let is_replaced = earlier_reads >= self.unchanged_reads;
        self.images[usize::from(is_replaced)].read_at(offset, buf)
    }

    fn check_unchanged(&self) -> io::Result<()> {
        if self.reads.load(Ordering::SeqCst) >= self.unchanged_reads {
            return Err(io::Error::other("changed"));
        }
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        Provenance::IMAGE_FILE
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }
}
