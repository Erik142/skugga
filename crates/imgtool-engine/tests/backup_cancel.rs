//! Cancelled backups (image-backup FR-10).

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

use imgtool_engine::source::Provenance;
use std::cell::Cell;
use std::env;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};

use backup_run::{new_repository, run, run_with};
use images::{Image, noise};
use imgtool_engine::Error;
use imgtool_engine::backup::Control;
use imgtool_engine::progress::Progress;
use imgtool_engine::report::Report;
use imgtool_engine::source::{BlockSource, MemorySource};
use imgtool_format::header::ObjectId;
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
/// Chunks of [`test_image`].
const CHUNKS: usize = 64;
const CANCELS: usize = 20;
/// Repeats a run of the test.
const SEED: &str = "IMGTOOL_CANCEL_SEED";

/// One partition in which every fourth chunk is zero.
fn test_image() -> Vec<u8> {
    let mut content = noise(1, CHUNKS * CHUNK);
    let zero = content.chunks_mut(CHUNK).skip(3).step_by(4);
    zero.for_each(|chunk| chunk.fill(0));
    Image::new(&[content]).bytes
}

/// Cancels in the read that exceeds a number of bytes.
struct CancellingSource {
    inner: MemorySource,
    cancel: CancelToken,
    bytes_left: Cell<Option<usize>>,
    chunks_read: Arc<AtomicUsize>,
    /// Another thread can cancel when the reader is just about to read a chunk.
    reads_last_chunk: Cell<bool>,
}

impl CancellingSource {
    /// Never cancels if `after` is `None`.
    fn new(cancel: &CancelToken, after: Option<usize>) -> Self {
        Self {
            inner: MemorySource::new(test_image()),
            cancel: cancel.clone(),
            bytes_left: Cell::new(after),
            chunks_read: Arc::default(),
            reads_last_chunk: Cell::new(false),
        }
    }

    fn count_down(&self, len: usize) {
        let Some(left) = self.bytes_left.get() else {
            return;
        };
        self.bytes_left.set(left.checked_sub(len));
        if left < len {
            self.cancel.cancel();
        }
    }
}

impl BlockSource for CancellingSource {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if buf.len() == CHUNK {
            let is_last = self.cancel.is_cancelled();
            let goes_on = self.reads_last_chunk.replace(is_last);
            assert!(!goes_on, "goes on after the cancel");
            self.chunks_read.fetch_add(1, Ordering::SeqCst);
        }
        self.count_down(buf.len());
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

/// Runs a backup and gives up the repository, which no thread can use any more then. Fails the
/// test if that takes longer than 10 s.
fn run_with_timeout(
    storage: Box<dyn Storage>,
    source: CancellingSource,
    on_progress: impl Fn(Progress) + Send + 'static,
) -> Result<Report, Error> {
    let (sender, result) = mpsc::channel();
    thread::spawn(move || {
        let repository = Repository::open_in(storage).unwrap();
        let control = Control {
            progress: &on_progress,
            cancel: &source.cancel,
        };
        let result = run_with(&source, &repository, &control);
        drop(repository);
        sender.send(result).unwrap();
    });
    result
        .recv_timeout(Duration::from_secs(10))
        .expect("the backup does not end")
}

/// A repository with one backup, which has nothing in common with [`test_image`].
fn repository_with_backup() -> (TempDir, ObjectId) {
    let (directory, repository) = new_repository(CHUNK);
    let image = Image::new(&[noise(1000, 5 * CHUNK)]);
    let report = run(&MemorySource::new(image.bytes), &repository).unwrap();
    (directory, report.backup_id)
}

fn local(root: &Path) -> Box<dyn Storage> {
    Box::new(LocalStorage::new(root))
}

fn expect_cancelled(result: &Result<Report, Error>, root: &Path, earlier: ObjectId, case: &str) {
    assert!(
        matches!(result, Err(Error::Cancelled)),
        "{case}: {result:?}"
    );
    let list = Repository::open(root).unwrap().backups().unwrap();
    assert!(list.damaged.is_empty(), "{case}: {:?}", list.damaged);
    let ids: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
    assert_eq!(ids, [earlier], "{case}");
}

fn seed() -> u64 {
    match env::var(SEED) {
        Ok(seed) => seed.parse().unwrap(),
        // `noise` uses the lower half of a seed.
        Err(_) => RandomState::new().hash_one(0) >> 32,
    }
}

#[test]
fn cancelled_backup_leaves_no_trace_in_list() {
    let seed = seed();
    println!("{SEED}={seed}");
    let (directory, earlier) = repository_with_backup();
    let root = directory.path();

    for (index, word) in noise(seed, CANCELS * 8).as_chunks().0.iter().enumerate() {
        // The run reads more than the partition, so it always gets there.
        let after = (u64::from_le_bytes(*word) % (CHUNKS * CHUNK) as u64) as usize;
        let source = CancellingSource::new(&CancelToken::default(), Some(after));

        let result = run_with_timeout(local(root), source, |_| {});

        let case = format!("seed {seed}, cancel {index}: after {after} bytes");
        expect_cancelled(&result, root, earlier, &case);
    }

    let cancel = CancelToken::default();
    let source = CancellingSource::new(&cancel, None);
    let on_progress = move |progress: Progress| {
        if progress.done == progress.total {
            cancel.cancel();
        }
    };
    let result = run_with_timeout(local(root), source, on_progress);
    expect_cancelled(&result, root, earlier, "on the last event");

    let source = CancellingSource::new(&CancelToken::default(), None);
    let next = run_with_timeout(local(root), source, |_| {});
    assert!(next.is_ok(), "{next:?}");
}

/// Storage that cancels the backup that uses it.
#[derive(Debug)]
struct CancellingStorage {
    inner: LocalStorage,
    cancel: CancelToken,
    moment: Moment,
}

#[derive(Debug)]
enum Moment {
    /// Before the first new file, once the source, which counts its reads here, is not read any
    /// more.
    ReaderWaits(Arc<AtomicUsize>),
    ManifestPublished,
}

fn wait_until_steady(count: &AtomicUsize) {
    let mut before = None;
    while before != Some(count.load(Ordering::SeqCst)) {
        before = Some(count.load(Ordering::SeqCst));
        thread::sleep(Duration::from_millis(100));
    }
}

impl Storage for CancellingStorage {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        if let Moment::ReaderWaits(chunks_read) = &self.moment {
            wait_until_steady(chunks_read);
            self.cancel.cancel();
        }
        self.inner.create_tmp(id)
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        self.inner.publish(tmp, name)?;
        if matches!(
            (&self.moment, name),
            (Moment::ManifestPublished, ObjectName::Manifest(_))
        ) {
            self.cancel.cancel();
        }
        Ok(())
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

#[test]
fn cancel_ends_a_reader_that_waits_for_a_buffer() {
    let (directory, earlier) = repository_with_backup();
    let cancel = CancelToken::default();
    let source = CancellingSource::new(&cancel, None);
    let chunks_read = Arc::clone(&source.chunks_read);
    let storage = CancellingStorage {
        inner: LocalStorage::new(directory.path()),
        cancel,
        moment: Moment::ReaderWaits(Arc::clone(&chunks_read)),
    };

    let result = run_with_timeout(Box::new(storage), source, |_| {});

    expect_cancelled(&result, directory.path(), earlier, "waiting");
    // It stopped because no buffer was free, not because the image was read.
    let chunks_read = chunks_read.load(Ordering::SeqCst);
    assert!((1..CHUNKS).contains(&chunks_read), "{chunks_read}");
}

#[test]
fn cancel_after_the_commit_point_has_no_effect() {
    let (directory, earlier) = repository_with_backup();
    let cancel = CancelToken::default();
    let source = CancellingSource::new(&cancel, None);
    let storage = CancellingStorage {
        inner: LocalStorage::new(directory.path()),
        cancel: cancel.clone(),
        moment: Moment::ManifestPublished,
    };

    let report = run_with_timeout(Box::new(storage), source, |_| {}).unwrap();

    assert!(cancel.is_cancelled());
    let repository = Repository::open(directory.path()).unwrap();
    let list = repository.backups().unwrap();
    let mut ids: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
    let mut expected = vec![earlier, report.backup_id];
    ids.sort();
    expected.sort();
    assert_eq!(ids, expected);
}
