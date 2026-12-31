//! Cancelled backups (image-backup FR-10).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[path = "support/probe.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod probe;

use std::env;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::{Duration, SystemTime};

use backup_run::{new_repository, run, run_with};
use images::{Image, noise};
use probe::Probe;
use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_engine::source::MemorySource;
use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
/// Chunks in a full request.
const REQUEST: usize = 16;
const REQUESTS: usize = 64;
/// Chunks of [`IMAGE`]. All of them need far more buffers than there are.
const CHUNKS: usize = REQUESTS * REQUEST;
const READERS: usize = 4;
const CANCELS: usize = 20;
/// Repeats a run of the test.
const SEED: &str = "SKUGGA_CANCEL_SEED";

/// One partition in which every fourth chunk is zero.
static IMAGE: LazyLock<Image> = LazyLock::new(|| {
    let mut content = noise(1, CHUNKS * CHUNK);
    let zero = content.chunks_mut(CHUNK).skip(3).step_by(4);
    zero.for_each(|chunk| chunk.fill(0));
    Image::new(&[content])
});

/// Reads of whole chunks that a source has seen.
#[derive(Debug, Default)]
struct Requests {
    all: AtomicUsize,
    /// Those that started after the cancel.
    late: AtomicUsize,
}

impl Requests {
    fn count(&self, len: usize, cancel: &CancelToken) {
        if len < CHUNK {
            return;
        }
        self.all.fetch_add(1, Ordering::SeqCst);
        if cancel.is_cancelled() {
            self.late.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Has [`IMAGE`] and cancels in the read that exceeds a number of bytes, or never.
fn source(cancel: &CancelToken, after: Option<usize>, requests: &Arc<Requests>) -> Probe<'static> {
    let (cancel, requests) = (cancel.clone(), Arc::clone(requests));
    let bytes_read = AtomicUsize::new(0);
    Probe::new(IMAGE.bytes.clone(), move |range| {
        requests.count(range.len(), &cancel);
        let read = bytes_read.fetch_add(range.len(), Ordering::SeqCst) + range.len();
        if after.is_some_and(|after| read > after) {
            cancel.cancel();
        }
        Ok(())
    })
}

/// Runs a backup and gives up the repository, which no thread can use any more then. Fails the
/// test if that takes longer than 10 s.
fn run_with_timeout(
    storage: Box<dyn Storage>,
    source: Probe<'static>,
    cancel: &CancelToken,
    on_progress: impl Fn(Progress) + Send + 'static,
) -> Result<Report, Error> {
    let (sender, result) = mpsc::channel();
    let cancel = cancel.clone();
    thread::spawn(move || {
        let repository = Repository::open_in(storage).unwrap();
        let control = Control {
            progress: &on_progress,
            cancel: &cancel,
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
        let (cancel, requests) = <(CancelToken, Arc<Requests>)>::default();
        let source = source(&cancel, Some(after), &requests);

        let result = run_with_timeout(local(root), source, &cancel, |_| {});

        let case = format!("seed {seed}, cancel {index}: after {after} bytes");
        expect_cancelled(&result, root, earlier, &case);
        // Each reader can have looked for a cancel just before.
        let late = requests.late.load(Ordering::SeqCst);
        assert!(late <= READERS, "{case}: {late} more reads");
    }

    let cancel = CancelToken::default();
    let token = cancel.clone();
    let on_progress = move |progress: Progress| {
        if progress.done == progress.total {
            token.cancel();
        }
    };
    let last = source(&cancel, None, &Arc::default());
    let result = run_with_timeout(local(root), last, &cancel, on_progress);
    expect_cancelled(&result, root, earlier, "on the last event");

    let cancel = CancelToken::default();
    let next = source(&cancel, None, &Arc::default());
    let next = run_with_timeout(local(root), next, &cancel, |_| {});
    assert!(next.is_ok(), "{next:?}");
}

/// The chunks of a request that failed are read again one by one.
#[test]
fn cancel_ends_the_search_for_a_bad_chunk() {
    let (directory, earlier) = repository_with_backup();
    let bad = IMAGE.partitions[0].start + (5 * REQUEST - 1) * CHUNK;
    let (cancel, requests) = <(CancelToken, Arc<Requests>)>::default();
    let searched = Arc::new(AtomicUsize::new(0));
    let (token, counts, singles) = (cancel.clone(), Arc::clone(&requests), Arc::clone(&searched));
    let source = Probe::new(IMAGE.bytes.clone(), move |range| {
        counts.count(range.len(), &token);
        if range.len() == CHUNK && singles.fetch_add(1, Ordering::SeqCst) == 2 {
            token.cancel();
        }
        if range.contains(&bad) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    });

    let result = run_with_timeout(local(directory.path()), source, &cancel, |_| {});

    expect_cancelled(&result, directory.path(), earlier, "search");
    assert_eq!(searched.load(Ordering::SeqCst), 3);
    let late = requests.late.load(Ordering::SeqCst);
    assert!(late <= READERS, "{late} more reads");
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
    ReadersWait(Arc<Requests>),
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
        if let Moment::ReadersWait(requests) = &self.moment {
            wait_until_steady(&requests.all);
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
fn cancel_ends_readers_that_wait_for_a_buffer() {
    let (directory, earlier) = repository_with_backup();
    let (cancel, requests) = <(CancelToken, Arc<Requests>)>::default();
    let source = source(&cancel, None, &requests);
    let storage = CancellingStorage {
        inner: LocalStorage::new(directory.path()),
        cancel: cancel.clone(),
        moment: Moment::ReadersWait(Arc::clone(&requests)),
    };

    let result = run_with_timeout(Box::new(storage), source, &cancel, |_| {});

    expect_cancelled(&result, directory.path(), earlier, "waiting");
    // They stopped because no buffer was free, not because the image was read.
    let count = requests.all.load(Ordering::SeqCst);
    assert!((1..REQUESTS).contains(&count), "{count}");
    let late = requests.late.load(Ordering::SeqCst);
    assert!(late <= READERS, "{late} more reads");
}

#[test]
fn cancel_after_the_commit_point_has_no_effect() {
    let (directory, earlier) = repository_with_backup();
    let cancel = CancelToken::default();
    let source = source(&cancel, None, &Arc::default());
    let storage = CancellingStorage {
        inner: LocalStorage::new(directory.path()),
        cancel: cancel.clone(),
        moment: Moment::ManifestPublished,
    };

    let report = run_with_timeout(Box::new(storage), source, &cancel, |_| {}).unwrap();

    assert!(cancel.is_cancelled());
    let repository = Repository::open(directory.path()).unwrap();
    let list = repository.backups().unwrap();
    let mut ids: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
    let mut expected = vec![earlier, report.backup_id];
    ids.sort();
    expected.sort();
    assert_eq!(ids, expected);
}
