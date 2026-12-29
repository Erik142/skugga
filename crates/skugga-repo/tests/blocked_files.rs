//! Other programs that block a rename or a deletion for a while, such as a virus scanner
//! (windows-storage FR-01, FR-02, BR-01, BR-05).

mod common;

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::session::SessionOptions;
use skugga_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};

use common::fixture::{back_up, create, noise_chunks};
use common::pruned::prune;
use common::tombstoned::retire;

const ID: ObjectId = ObjectId::from_bytes([0xab; 16]);

/// Told the file that is about to be renamed or removed.
type Before = Box<dyn Fn(&ObjectName) + Send + Sync>;

#[derive(Default)]
struct Seen {
    operations: AtomicUsize,
    /// The longest rename or deletion.
    slowest: Mutex<Duration>,
}

/// Local storage that shows what it does.
struct Watched {
    inner: LocalStorage,
    seen: Arc<Seen>,
    before: Before,
}

fn open_watched(root: &Path, before: Before) -> (Repository, Arc<Seen>) {
    let seen = Arc::new(Seen::default());
    let storage = Watched {
        inner: LocalStorage::new(root),
        seen: Arc::clone(&seen),
        before,
    };
    (Repository::open_in(Box::new(storage)).unwrap(), seen)
}

impl Watched {
    fn timed(&self, file: ObjectName, change: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        (self.before)(&file);
        let start = Instant::now();
        let result = change();
        let mut slowest = self.seen.slowest.lock().unwrap();
        *slowest = start.elapsed().max(*slowest);
        result
    }
}

impl std::fmt::Debug for Watched {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.inner.fmt(f)
    }
}

impl Storage for Watched {
    fn start_operation(&self) {
        self.seen.operations.fetch_add(1, Ordering::Relaxed);
        self.inner.start_operation();
    }

    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        self.inner.create_tmp(id)
    }

    /// Tells of the file in `tmp/`, or of the manifest that it becomes.
    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        let file = match name {
            ObjectName::Manifest(_) => ObjectName::Tmp(*tmp),
            other => *other,
        };
        self.timed(file, || self.inner.publish(tmp, name))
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
        self.timed(*name, || self.inner.remove(name))
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.inner.lock(name, mode)
    }
}

/// BR-01: what one operation may wait starts anew with each.
#[test]
fn each_operation_starts_a_new_budget() {
    let dir = tempfile::tempdir().unwrap();
    let backup = back_up(&create(dir.path(), 0), "", &noise_chunks(0..1)).unwrap();
    let (repository, seen) = open_watched(dir.path(), Box::new(|_| {}));
    let operations = || seen.operations.swap(0, Ordering::Relaxed);

    drop(
        repository
            .start_session(&SessionOptions::default())
            .unwrap(),
    );
    assert_eq!(operations(), 1, "session");
    repository.forget(&[backup]).unwrap();
    assert_eq!(operations(), 1, "forget");
    back_up(&repository, "", &noise_chunks(1..2)).unwrap();
    assert_eq!(operations(), 1, "backup");
    prune(&repository).unwrap();
    assert_eq!(operations(), 1, "prune");
    retire(&repository).unwrap();
    assert_eq!(operations(), 1, "retire damaged");
}

/// BR-05.
#[test]
fn file_open_for_reading_can_be_renamed_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(dir.path());
    let mut tmp = storage.create_tmp(&ID).unwrap();
    tmp.write_all(b"content").unwrap();
    drop(tmp);
    let name = ObjectName::Manifest(ID);

    let unpublished = storage.open_read(&ObjectName::Tmp(ID)).unwrap();
    storage.publish(&ID, &name).unwrap();
    let published = storage.open_read(&name).unwrap();
    storage.remove(&name).unwrap();

    assert_eq!(published.size().unwrap(), 7);
    drop(unpublished);
    assert_eq!(storage.list(ObjectKind::Manifest).unwrap(), []);
}

/// What only Windows can show. The other program is another process.
#[cfg(windows)]
mod on_windows {
    use std::fs::{self, OpenOptions};
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use std::sync::mpsc::{self, Sender};
    use std::thread::{self, JoinHandle};

    use skugga_repo::Error;
    use skugga_repo::error::StorageOp;

    use super::common::child::{Child, run_as_child};
    use super::common::fixture::{backup_ids, read_chunks};
    use super::common::pruned::{Duplicated, age_tombstones, pack_ids};
    use super::*;

    const NOT_SHARED: u32 = 0;
    /// `FILE_SHARE_READ | FILE_SHARE_WRITE`, but not `FILE_SHARE_DELETE`.
    const NOT_FOR_DELETION: u32 = 3;
    /// `FILE_SHARE_READ | FILE_SHARE_DELETE`, but not `FILE_SHARE_WRITE`.
    const NOT_FOR_WRITING: u32 = 5;
    const OPEN_ELSEWHERE: &str = "another program has it open";

    /// The child: opens the files that the list names, and holds them until its input ends.
    #[test]
    fn hold_files_as_child() {
        run_as_child(|list| {
            let list = fs::read_to_string(list).unwrap();
            let mut lines = list.lines();
            let share: u32 = lines.next().unwrap().parse().unwrap();
            let mut options = OpenOptions::new();
            options.read(true).share_mode(share);
            let held: Vec<_> = lines.map(|path| options.open(path).unwrap()).collect();
            eprintln!("held");
            io::stdin().read_line(&mut String::new()).unwrap();
            drop(held);
        });
    }

    /// Files held by another process, at most until this is dropped.
    struct Held {
        release: Option<Sender<()>>,
        holder: Option<JoinHandle<()>>,
    }

    impl Drop for Held {
        fn drop(&mut self) {
            drop(self.release.take());
            // A failure of the holder has its own message.
            let _ = self.holder.take().map(JoinHandle::join);
        }
    }

    /// Returns once the files are open. They are released after `limit` at the latest.
    fn hold(share: u32, files: &[PathBuf], limit: Duration) -> Held {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("list");
        let lines = files.iter().map(|file| format!("\n{}", file.display()));
        fs::write(&list, format!("{share}{}", lines.collect::<String>())).unwrap();
        let child = Child::start("on_windows::hold_files_as_child", &list);
        assert_eq!(child.line(), "held");
        let (release, released) = mpsc::channel::<()>();
        let holder = thread::spawn(move || {
            // Ends early if the sender is dropped.
            let _ = released.recv_timeout(limit);
            child.finish();
        });
        Held {
            release: Some(release),
            holder: Some(holder),
        }
    }

    /// What the storage said.
    fn cause(error: &Error) -> String {
        let Error::Storage { source, .. } = error else {
            panic!("{error:?}");
        };
        source.to_string()
    }

    fn file(root: &Path, name: ObjectName) -> PathBuf {
        let mut path = root.to_owned();
        path.extend(name.to_string().split('/'));
        path
    }

    /// Holds the first file of this kind right before it is renamed or removed.
    fn hold_before(
        root: &Path,
        is_wanted: fn(&ObjectName) -> bool,
        (share, limit): (u32, Duration),
    ) -> (Repository, Arc<Seen>) {
        let root_of_files = root.to_owned();
        let held = OnceLock::new();
        let before = move |name: &ObjectName| {
            let wanted = is_wanted(name).then(|| file(&root_of_files, *name));
            wanted.map(|wanted| held.get_or_init(|| hold(share, &[wanted], limit)));
        };
        open_watched(root, Box::new(before))
    }

    #[test]
    fn publish_waits_for_a_blocking_program() {
        let dir = tempfile::tempdir().unwrap();
        let storage = LocalStorage::new(dir.path());
        let mut tmp = storage.create_tmp(&ID).unwrap();
        tmp.write_all(b"content").unwrap();
        tmp.sync().unwrap();
        drop(tmp);
        let unpublished = file(dir.path(), ObjectName::Tmp(ID));
        let held = hold(NOT_SHARED, &[unpublished], Duration::from_secs(2));
        let start = Instant::now();

        storage.publish(&ID, &ObjectName::Manifest(ID)).unwrap();

        assert!(start.elapsed() > Duration::from_secs(1), "did not wait");
        drop(held);
        let published = file(dir.path(), ObjectName::Manifest(ID));
        assert_eq!(fs::read(published).unwrap(), b"content");
    }

    /// A program that lets the rename pass can still keep the file from being opened for the flush.
    #[test]
    fn flush_of_a_published_file_waits_for_a_blocking_program() {
        let dir = tempfile::tempdir().unwrap();
        let storage = LocalStorage::new(dir.path());
        drop(storage.create_tmp(&ID).unwrap());
        let unpublished = file(dir.path(), ObjectName::Tmp(ID));
        let held = hold(NOT_FOR_WRITING, &[unpublished], Duration::from_secs(2));
        let start = Instant::now();
        let name = ObjectName::Manifest(ID);
        storage.publish(&ID, &name).unwrap();
        assert!(start.elapsed() < Duration::from_secs(1), "rename waited");

        storage.sync_published(&name).unwrap();

        assert!(start.elapsed() > Duration::from_secs(1), "did not wait");
        drop(held);
    }

    #[test]
    fn publish_gives_up_after_ten_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let earlier = back_up(&create(dir.path(), 0), "", &noise_chunks(0..1)).unwrap();
        // The manifest is the only file whose publication tells of its name in `tmp/`.
        let is_manifest = |name: &ObjectName| matches!(name, ObjectName::Tmp(_));
        let holding = (NOT_SHARED, Duration::from_secs(30));
        let (repository, seen) = hold_before(dir.path(), is_manifest, holding);

        let result = back_up(&repository, "", &noise_chunks(1..2));

        let Err(Error::Storage { op, source }) = result else {
            panic!("{result:?}");
        };
        assert_eq!(op, StorageOp::Publish);
        let message = source.to_string();
        assert!(message.contains(".man: "), "{message}");
        assert!(message.contains(OPEN_ELSEWHERE), "{message}");
        let waited = *seen.slowest.lock().unwrap();
        let expected = Duration::from_secs(10)..=Duration::from_secs(12);
        assert!(expected.contains(&waited), "{waited:?}");
        drop(repository);
        assert_eq!(
            backup_ids(&Repository::open(dir.path()).unwrap()),
            [earlier]
        );
    }

    #[test]
    fn delete_waits_for_a_blocking_program() {
        let scenario = Duplicated::new();
        let is_pack = |name: &ObjectName| matches!(name, ObjectName::Pack(_));
        let holding = (NOT_FOR_DELETION, Duration::from_secs(2));
        let (repository, seen) = hold_before(scenario.root(), is_pack, holding);

        let report = prune(&repository).unwrap();

        assert!(report.undeleted.is_empty(), "{:?}", report.undeleted);
        assert_eq!(report.deleted, scenario.packs[0]);
        let waited = *seen.slowest.lock().unwrap();
        assert!(waited > Duration::from_secs(1), "{waited:?}");
        let left = pack_ids(scenario.root());
        assert!(scenario.packs[0].iter().all(|pack| !left.contains(pack)));
        scenario.assert_readable();
    }

    #[test]
    fn blocked_deletions_share_one_minute() {
        let dir = tempfile::tempdir().unwrap();
        let repository = create(dir.path(), 0);
        let kept = back_up(&repository, "", &noise_chunks(0..3)).unwrap();
        let needed = pack_ids(dir.path());
        // Nine chunks and their map, each in a pack of its own.
        let forgotten = back_up(&repository, "", &noise_chunks(10..19)).unwrap();
        let mut dead = pack_ids(dir.path());
        dead.retain(|pack| !needed.contains(pack));
        assert_eq!(dead.len(), 10);
        repository.forget(&[forgotten]).unwrap();
        prune(&repository).unwrap();
        age_tombstones(dir.path());
        let names = dead.iter().copied().map(ObjectName::Pack);
        let files: Vec<_> = names.clone().map(|it| file(dir.path(), it)).collect();
        let held = hold(NOT_FOR_DELETION, &files, Duration::from_secs(150));
        let start = Instant::now();

        let report = prune(&repository).unwrap();

        let taken = start.elapsed();
        let expected = Duration::from_secs(60)..Duration::from_secs(90);
        assert!(expected.contains(&taken), "{taken:?}");
        let undeleted: Vec<_> = report.undeleted.iter().map(|it| it.file).collect();
        assert_eq!(undeleted, names.collect::<Vec<_>>());
        for (pack, left) in dead.iter().zip(&report.undeleted) {
            let message = cause(&left.error);
            assert!(message.contains(&format!("{pack}.pack: ")), "{message}");
            assert!(message.contains(OPEN_ELSEWHERE), "{message}");
        }
        drop(held);
        assert!(read_chunks(&repository, &kept).unwrap() == noise_chunks(0..3));
    }
}
