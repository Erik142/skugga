//! Backups that fail in the middle of the run (image-backup AC-15).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "../../imgtool-repo/tests/common/fault_storage.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fault_storage;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;

use imgtool_engine::source::Provenance;
use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};

use backup_content::read_streams;
use fault_storage::{FaultStorage, Faults, Op};
use images::{Image, noise};
use imgtool_engine::Error;
use imgtool_engine::backup::{Backup, BackupOptions, Control};
use imgtool_engine::progress::Progress;
use imgtool_engine::report::Report;
use imgtool_engine::source::{BlockSource, MemorySource};
use imgtool_format::header::ObjectId;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};
use imgtool_repo::{CreateOptions, Repository};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
/// Chunks of the image whose backup fails. None of them is in the earlier backup.
const CHUNKS: usize = 64;
/// Room for about half of them.
const ROOM: u64 = (CHUNKS / 2 * CHUNK) as u64;

/// A source that counts reads of whole chunks and can have a bad sector.
struct TestSource {
    inner: MemorySource,
    bad: Option<u64>,
    chunks_read: Arc<AtomicUsize>,
}

impl TestSource {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            inner: MemorySource::new(bytes),
            bad: None,
            chunks_read: Arc::default(),
        }
    }
}

impl BlockSource for TestSource {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let range = offset..offset + buf.len() as u64;
        if self.bad.is_some_and(|bad| range.contains(&bad)) {
            return Err(io::Error::other("bad sector"));
        }
        if buf.len() == CHUNK {
            self.chunks_read.fetch_add(1, Ordering::SeqCst);
        }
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

fn run(source: &dyn BlockSource, repository: &Repository, workers: usize) -> Result<Report, Error> {
    let backup = Backup {
        source,
        repository,
        options: &BackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
    };
    backup.run(NonZeroUsize::new(workers).unwrap())
}

/// Like [`run`], but fails the test if the call does not return within 10 s.
fn run_with_timeout(
    source: TestSource,
    storage: Box<dyn Storage>,
    workers: usize,
) -> Result<Report, Error> {
    let (sender, result) = mpsc::channel();
    thread::spawn(move || {
        let repository = Repository::open_in(storage).unwrap();
        sender.send(run(&source, &repository, workers)).unwrap();
    });
    result
        .recv_timeout(Duration::from_secs(10))
        .expect("the backup does not end")
}

/// A repository with one backup.
struct Scenario {
    directory: TempDir,
    earlier: ObjectId,
    content: Vec<u8>,
}

impl Scenario {
    fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let options = CreateOptions {
            chunk_size: CHUNK as u32,
            // Two chunks to a pack.
            target_pack_size: 2 * CHUNK as u32,
            ..CreateOptions::default()
        };
        let repository = Repository::create(directory.path(), &options).unwrap();
        let content = noise(1000, 5 * CHUNK);
        let image = Image::new(std::slice::from_ref(&content));
        let report = run(&TestSource::new(image.bytes), &repository, 2).unwrap();
        Self {
            directory,
            earlier: report.backup_id,
            content,
        }
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    /// Checks that the earlier backup is the only one and complete, and that the repository can
    /// be used again.
    fn check(&self, case: &str) {
        let repository = Repository::open(self.root()).unwrap();
        let list = repository.backups().unwrap();
        assert!(list.damaged.is_empty(), "{case}: {:?}", list.damaged);
        let ids: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
        assert_eq!(ids, [self.earlier], "{case}");
        let streams = read_streams(&repository, &self.earlier);
        assert!(streams[0].bytes == self.content, "{case}");

        let next = run(&TestSource::new(new_image().bytes), &repository, 2);
        assert!(next.is_ok(), "{case}: {next:?}");
    }
}

fn new_image() -> Image {
    Image::new(&[noise(1, CHUNKS * CHUNK)])
}

/// Fails unless the faults hit while chunks were being stored.
fn expect_mid_run(faults: &Faults, case: &str) {
    let log = faults.log();
    let published = |kind: fn(&ObjectName) -> bool| {
        let is_kind = |op: &&Op| matches!(op, Op::Publish(_, name) if kind(name));
        log.iter().filter(is_kind).count()
    };
    let packs = published(|name| matches!(name, ObjectName::Pack(_)));
    assert!((1..CHUNKS / 2).contains(&packs), "{case}: {packs} packs");
    let indexes = published(|name| matches!(name, ObjectName::Index(_)));
    assert_eq!(indexes, 0, "{case}");
}

#[test]
fn failed_backup_joins_threads_and_keeps_earlier_backups() {
    type Expected = fn(&Error, u64) -> bool;
    let bad_chunk = new_image().partitions[0].start as u64 + (CHUNKS / 2 * CHUNK) as u64;
    let cases: [(&str, Expected); 3] = [
        (
            "source read error",
            |error, bad_chunk| matches!(error, Error::Source { offset, .. } if *offset == bad_chunk),
        ),
        ("full repository", |error, _| {
            matches!(error, Error::StorageFull)
        }),
        ("vanished repository", |error, _| {
            matches!(error, Error::Storage { .. })
        }),
    ];
    for workers in [1, 4] {
        for (name, is_expected) in cases {
            let case = format!("{name}, {workers} workers");
            let scenario = Scenario::new();
            let mut source = TestSource::new(new_image().bytes);
            let storage = FaultStorage::new(scenario.root());
            let faults = storage.faults();
            match name {
                "source read error" => source.bad = Some(bad_chunk + 1000),
                "full repository" => faults.full_at(ObjectKind::Pack, ROOM),
                // After some packs; `expect_mid_run` checks that.
                _ => faults.stop_after(100),
            }

            let result = run_with_timeout(source, Box::new(storage), workers);

            let error = result.expect_err(&case);
            assert!(is_expected(&error, bad_chunk), "{case}: {error:?}");
            expect_mid_run(&faults, &case);
            scenario.check(&case);
        }
    }
}

/// Storage in which the first new file fails, but only once nothing is read any more.
#[derive(Debug)]
struct StallingStorage {
    inner: LocalStorage,
    chunks_read: Arc<AtomicUsize>,
}

impl Storage for StallingStorage {
    fn create_tmp(&self, _: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        let chunks_read = || self.chunks_read.load(Ordering::SeqCst);
        let mut before = None;
        while before != Some(chunks_read()) {
            before = Some(chunks_read());
            thread::sleep(Duration::from_millis(100));
        }
        Err(io::ErrorKind::StorageFull.into())
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        self.inner.publish(tmp, name)
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.inner.sync_published(name)
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        self.inner.sync_names(names)
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        self.inner.open_read(name)
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        self.inner.list(kind)
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        self.inner.len(name)
    }

    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime> {
        self.inner.modified(name)
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        self.inner.remove(name)
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.inner.lock(name, mode)
    }
}

/// One worker has the smallest buffer pool.
#[test]
fn failed_writer_ends_a_reader_that_waits_for_a_buffer() {
    let scenario = Scenario::new();
    let source = TestSource::new(new_image().bytes);
    let chunks_read = Arc::clone(&source.chunks_read);
    let storage = StallingStorage {
        inner: LocalStorage::new(scenario.root()),
        chunks_read: Arc::clone(&chunks_read),
    };

    let result = run_with_timeout(source, Box::new(storage), 1);

    assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
    // It stopped because no buffer was free, not because the image was read.
    let chunks_read = chunks_read.load(Ordering::SeqCst);
    assert!((1..CHUNKS).contains(&chunks_read), "{chunks_read}");
    scenario.check("stalled");
}

/// Zero chunks do not wait for the session, so the worker waits for the writer and only the
/// closing of a queue can end the reader.
#[test]
fn failed_writer_ends_a_reader_when_the_workers_wait_to_send() {
    let scenario = Scenario::new();
    let mut content = noise(1, CHUNK);
    content.resize(CHUNKS * CHUNK, 0);
    let source = TestSource::new(Image::new(&[content]).bytes);
    let storage = StallingStorage {
        inner: LocalStorage::new(scenario.root()),
        chunks_read: Arc::clone(&source.chunks_read),
    };

    let result = run_with_timeout(source, Box::new(storage), 1);

    assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
    scenario.check("zeros behind the failing chunk");
}
