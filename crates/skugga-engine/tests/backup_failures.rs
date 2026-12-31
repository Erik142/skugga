//! Backups that fail in the middle of the run (image-backup AC-15).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "../../skugga-repo/tests/common/fault_storage.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod fault_storage;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;
#[path = "support/probe.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod probe;

use std::io;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::{Duration, SystemTime};

use backup_content::read_streams;
use fault_storage::{FaultStorage, Faults, Op};
use images::{Image, noise};
use probe::Probe;
use skugga_engine::Error;
use skugga_engine::backup::{Backup, BackupOptions, Control};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_engine::source::BlockSource;
use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};
use skugga_repo::{CreateOptions, Repository};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
/// Chunks in a full request.
const REQUEST: usize = 16;
const REQUESTS: usize = 64;
/// Chunks in a full pack.
const PACK: usize = 4 * REQUEST;
/// Chunks of [`IMAGE`]. All of them need far more buffers than there are.
const CHUNKS: usize = REQUESTS * REQUEST;
const READERS: usize = 4;
/// Room for about half of them.
const ROOM: u64 = (CHUNKS / 2 * CHUNK) as u64;

/// The image whose backup fails. Nothing of it is in the earlier backup.
static IMAGE: LazyLock<Image> = LazyLock::new(|| Image::new(&[noise(1, CHUNKS * CHUNK)]));

/// Counts reads of whole chunks and can have a bad sector.
fn source(bytes: Vec<u8>, bad: Option<usize>, requests: &Arc<AtomicUsize>) -> Probe<'static> {
    let requests = Arc::clone(requests);
    Probe::new(bytes, move |range| {
        if range.len() >= CHUNK {
            requests.fetch_add(1, Ordering::SeqCst);
        }
        if bad.is_some_and(|bad| range.contains(&bad)) {
            return Err(io::Error::other("bad sector"));
        }
        Ok(())
    })
}

fn intact(bytes: Vec<u8>) -> Probe<'static> {
    source(bytes, None, &Arc::default())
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
    source: Probe<'static>,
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
            // Many packs, but not so many that flushing them takes long.
            target_pack_size: (PACK * CHUNK) as u32,
            ..CreateOptions::default()
        };
        let repository = Repository::create(directory.path(), &options).unwrap();
        let content = noise(1000, 5 * CHUNK);
        let image = Image::new(std::slice::from_ref(&content));
        let report = run(&intact(image.bytes), &repository, 2).unwrap();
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

        let next = run(&intact(IMAGE.bytes.clone()), &repository, 2);
        assert!(next.is_ok(), "{case}: {next:?}");
    }
}

/// Fails unless the faults hit while chunks were being stored.
fn expect_mid_run(faults: &Faults, case: &str) {
    let log = faults.log();
    let published = |kind: fn(&ObjectName) -> bool| {
        let is_kind = |op: &&Op| matches!(op, Op::Publish(_, name) if kind(name));
        log.iter().filter(is_kind).count()
    };
    let packs = published(|name| matches!(name, ObjectName::Pack(_)));
    assert!((1..CHUNKS / PACK).contains(&packs), "{case}: {packs} packs");
    let indexes = published(|name| matches!(name, ObjectName::Index(_)));
    assert_eq!(indexes, 0, "{case}");
}

#[test]
fn failed_backup_joins_threads_and_keeps_earlier_backups() {
    type Expected = fn(&Error, usize) -> bool;
    let bad_chunk = IMAGE.partitions[0].start + (CHUNKS / 2 + 3) * CHUNK;
    let cases: [(&str, Expected); 3] = [
        (
            "source read error",
            |error, bad_chunk| matches!(error, Error::Source { offset, .. } if *offset == bad_chunk as u64),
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
            let mut bad = None;
            let storage = FaultStorage::new(scenario.root());
            let faults = storage.faults();
            match name {
                "source read error" => bad = Some(bad_chunk + 1000),
                "full repository" => faults.full_at(ObjectKind::Pack, ROOM),
                // After some packs; `expect_mid_run` checks that.
                _ => faults.stop_after(100),
            }

            let source = source(IMAGE.bytes.clone(), bad, &Arc::default());
            let result = run_with_timeout(source, Box::new(storage), workers);

            let error = result.expect_err(&case);
            assert!(is_expected(&error, bad_chunk), "{case}: {error:?}");
            expect_mid_run(&faults, &case);
            scenario.check(&case);
        }
    }
}

/// Storage in which the first new file fails, but only once no read started for a while.
#[derive(Debug)]
struct StallingStorage {
    inner: LocalStorage,
    requests: Arc<AtomicUsize>,
    /// How many of them there were then.
    before_error: Arc<AtomicUsize>,
    error: io::ErrorKind,
    /// How long that is. Zero to fail at once.
    quiet_time: Duration,
}

impl StallingStorage {
    /// Returns the storage and the counter for the source.
    fn new(scenario: &Scenario, error: io::ErrorKind) -> (Self, Arc<AtomicUsize>) {
        let requests = Arc::default();
        let storage = Self {
            inner: LocalStorage::new(scenario.root()),
            requests: Arc::clone(&requests),
            before_error: Arc::default(),
            error,
            quiet_time: Duration::from_millis(100),
        };
        (storage, requests)
    }
}

impl Storage for StallingStorage {
    fn create_tmp(&self, _: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        let requests = || self.requests.load(Ordering::SeqCst);
        let mut before = None;
        while before != Some(requests()) {
            before = Some(requests());
            thread::sleep(self.quiet_time);
        }
        self.before_error.store(requests(), Ordering::SeqCst);
        Err(self.error.into())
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
fn failed_writer_ends_readers_that_wait_for_a_buffer() {
    use io::ErrorKind::{NotConnected, StorageFull};
    for (workers, kind) in [
        (1, StorageFull),
        (4, StorageFull),
        (1, NotConnected),
        (4, NotConnected),
    ] {
        let case = format!("{kind:?}, {workers} workers");
        let scenario = Scenario::new();
        let (storage, requests) = StallingStorage::new(&scenario, kind);
        let before_error = Arc::clone(&storage.before_error);
        let source = source(IMAGE.bytes.clone(), None, &requests);

        let result = run_with_timeout(source, Box::new(storage), workers);

        let is_expected = match kind {
            StorageFull => matches!(result, Err(Error::StorageFull)),
            _ => matches!(&result, Err(Error::Storage { source, .. }) if source.kind() == kind),
        };
        assert!(is_expected, "{case}: {result:?}");
        // They stopped because no buffer was free, not because the image was read.
        let before = before_error.load(Ordering::SeqCst);
        assert!((1..REQUESTS).contains(&before), "{case}: {before}");
        let late = requests.load(Ordering::SeqCst) - before;
        assert!(late <= READERS, "{case}: {late} more reads");
        scenario.check(&case);
    }
}

/// With so many workers, the readers never wait for a buffer. Only the error can stop them.
#[test]
fn failed_writer_stops_readers_that_have_buffers() {
    let scenario = Scenario::new();
    let (mut storage, requests) = StallingStorage::new(&scenario, io::ErrorKind::StorageFull);
    storage.quiet_time = Duration::ZERO;
    let before_error = Arc::clone(&storage.before_error);
    let counter = Arc::clone(&requests);
    let source = Probe::new(IMAGE.bytes.clone(), move |range| {
        if range.len() >= CHUNK {
            counter.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    });

    let result = run_with_timeout(source, Box::new(storage), REQUESTS);

    assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
    let before = before_error.load(Ordering::SeqCst);
    let late = requests.load(Ordering::SeqCst) - before;
    assert!(late <= READERS, "{late} more reads after {before}");
    scenario.check("slow source");
}

/// Zero chunks do not wait for the session, so the worker waits for the writer and only the
/// closing of a queue can end the readers.
#[test]
fn failed_writer_ends_readers_when_the_workers_wait_to_send() {
    let scenario = Scenario::new();
    let mut content = noise(1, CHUNK);
    content.resize(CHUNKS * CHUNK, 0);
    let (storage, requests) = StallingStorage::new(&scenario, io::ErrorKind::StorageFull);
    let source = source(Image::new(&[content]).bytes, None, &requests);

    let result = run_with_timeout(source, Box::new(storage), 1);

    assert!(matches!(result, Err(Error::StorageFull)), "{result:?}");
    scenario.check("zeros behind the failing chunk");
}
