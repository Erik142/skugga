//! What a session refuses, and what it cleans up (FR-04, FR-14 to FR-17).

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime};
use std::{env, fs, thread};

use skugga_format::Feature;
use skugga_format::blob::BlobType;
use skugga_format::header::{self, ObjectId, TRAILER_LEN};
use skugga_repo::cancel::CancelToken;
use skugga_repo::error::StorageOp;
use skugga_repo::session::{Session, SessionOptions};
use skugga_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};
use skugga_repo::{Error, Repository};

use common::fault_storage::{FaultStorage, Faults, Op};
use common::fixture::{back_up, backup_ids, create, noise_chunks, read_chunks, store};

const PACK_SIZE: u32 = 256 << 10;
const LEFTOVER: ObjectId = ObjectId::from_bytes([9; 16]);

fn start(repository: &Repository) -> Result<Session<'_>, Error> {
    repository.start_session(&SessionOptions::default())
}

/// Opens a repository through storage that logs its operations.
fn open_logged(root: &Path) -> (Repository, Faults) {
    let storage = FaultStorage::new(root);
    let faults = storage.faults();
    (Repository::open_in(Box::new(storage)).unwrap(), faults)
}

/// Leaves a file in `tmp/` as an interrupted session does, and returns its path.
fn leave_tmp_file(root: &Path) -> PathBuf {
    let mut file = LocalStorage::new(root).create_tmp(&LEFTOVER).unwrap();
    file.write_all(b"left").unwrap();
    root.join(ObjectName::Tmp(LEFTOVER).to_string())
}

/// The content of `repo.cfg` and of all packs, indexes and manifests.
fn published_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let storage = LocalStorage::new(root);
    let mut names = vec![ObjectName::Config];
    for kind in [ObjectKind::Pack, ObjectKind::Index, ObjectKind::Manifest] {
        names.extend(storage.list(kind).unwrap().iter().map(|file| file.name));
    }
    let read = |name: ObjectName| (name.to_string(), fs::read(root.join(name.to_string())));
    let files = names.into_iter().map(read);
    files.map(|(name, file)| (name, file.unwrap())).collect()
}

/// Turns a file that ends with a trailer into one written by format version 1.1.
fn raise_minor_version(path: &Path) {
    let mut file = fs::read(path).unwrap();
    file.truncate(file.len() - TRAILER_LEN);
    file[10..12].copy_from_slice(&1_u16.to_le_bytes());
    header::seal(&mut file);
    fs::write(path, file).unwrap();
}

#[test]
fn newer_minor_version_is_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let chunks = noise_chunks(0..3);
    let id = back_up(&create(dir.path(), PACK_SIZE), "", &chunks).unwrap();
    for name in published_files(dir.path()).into_keys() {
        // Reading a blob does not look at the header of its pack.
        if !name.starts_with("packs/") {
            raise_minor_version(&dir.path().join(name));
        }
    }
    let leftover = leave_tmp_file(dir.path());

    let (repository, faults) = open_logged(dir.path());
    assert_eq!(backup_ids(&repository), [id]);
    assert_eq!(read_chunks(&repository, &id).unwrap(), chunks);

    let before = faults.log().len();
    let what = match start(&repository).err() {
        Some(Error::Unsupported { what }) => what,
        other => panic!("expected Unsupported, got {other:?}"),
    };
    assert_eq!(what, Feature::MinorVersion(1));
    assert_eq!(faults.log()[before..], [], "the repository was accessed");
    assert!(leftover.exists());
}

#[test]
fn cancel_creates_no_backup() {
    let dir = tempfile::tempdir().unwrap();
    let chunks = noise_chunks(0..2);
    let earlier = back_up(&create(dir.path(), PACK_SIZE), "", &chunks).unwrap();
    let (repository, faults) = open_logged(dir.path());

    // Every blob checks the token, whether it is new, already stored or a map.
    for (blob_type, raw) in [
        (BlobType::Data, &b"new"[..]),
        (BlobType::Data, &chunks[0]),
        (BlobType::Map, b"map"),
    ] {
        let cancel = CancelToken::default();
        let mut session = start(&repository).unwrap();
        store(&mut session, "", &noise_chunks(2..4)).unwrap();
        session.put(blob_type, b"not cancelled", &cancel).unwrap();
        let before = faults.log().len();
        cancel.cancel();
        let result = session.put(blob_type, raw, &cancel);
        assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
        assert_eq!(faults.log()[before..], [], "{blob_type:?} was written");
    }

    let cancel = CancelToken::default();
    let mut session = start(&repository).unwrap();
    let content = store(&mut session, "", &noise_chunks(2..4)).unwrap();
    let before = faults.log().len();
    cancel.cancel();
    let result = session.commit(content, &cancel);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert_eq!(faults.log()[before..], [], "the commit wrote something");

    assert_eq!(backup_ids(&repository), [earlier]);
    assert_eq!(read_chunks(&repository, &earlier).unwrap(), chunks);
}

/// A moment in a commit of one stream with one map, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Moment {
    /// After the last blob is written.
    IndexPublished,
    /// While the last map is checked, after which only the lock and the manifest remain.
    MapRead,
}

/// Local storage that cancels a token at a certain moment.
#[derive(Debug)]
struct CancelAt(LocalStorage, CancelToken, Moment);

impl CancelAt {
    fn reached(&self, moment: Moment) {
        if self.2 == moment {
            self.1.cancel();
        }
    }
}

impl Storage for CancelAt {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        self.0.create_tmp(id)
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        if matches!(name, ObjectName::Index(_)) {
            self.reached(Moment::IndexPublished);
        }
        self.0.publish(tmp, name)
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.0.sync_published(name)
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        self.0.sync_names(names)
    }

    fn open_read(&self, name: &ObjectName) -> io::Result<Box<dyn ReadFile>> {
        if matches!(name, ObjectName::Pack(_)) {
            self.reached(Moment::MapRead);
        }
        self.0.open_read(name)
    }

    fn list(&self, kind: ObjectKind) -> io::Result<Vec<ListedObject>> {
        self.0.list(kind)
    }

    fn len(&self, name: &ObjectName) -> io::Result<u64> {
        self.0.len(name)
    }

    fn modified(&self, name: &ObjectName) -> io::Result<SystemTime> {
        self.0.modified(name)
    }

    fn remove(&self, name: &ObjectName) -> io::Result<()> {
        self.0.remove(name)
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.0.lock(name, mode)
    }
}

#[test]
fn cancel_during_commit_creates_no_backup() {
    for moment in [Moment::IndexPublished, Moment::MapRead] {
        let dir = tempfile::tempdir().unwrap();
        create(dir.path(), PACK_SIZE);
        let cancel = CancelToken::default();
        let storage = CancelAt(LocalStorage::new(dir.path()), cancel.clone(), moment);
        let repository = Repository::open_in(Box::new(storage)).unwrap();
        let mut session = start(&repository).unwrap();
        let content = store(&mut session, "", &noise_chunks(0..2)).unwrap();
        assert!(!cancel.is_cancelled(), "{moment:?}");

        let result = session.commit(content, &cancel);

        assert!(cancel.is_cancelled(), "{moment:?} was not reached");
        let is_cancelled = matches!(result, Err(Error::Cancelled));
        assert!(is_cancelled, "{moment:?}: {result:?}");
        assert_eq!(backup_ids(&repository), [], "{moment:?}");
    }
}

#[test]
fn leftover_tmp_files_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    back_up(&repository, "", &noise_chunks(0..3)).unwrap();
    let published = published_files(dir.path());
    let tmp = dir.path().join("tmp");
    leave_tmp_file(dir.path());
    // Names that no session gives, such as those a file manager or a copied file leaves.
    for name in [
        ".DS_Store",
        "._09090909090909090909090909090909",
        "ABABABABABABABABABABABABABABABAB",
        "abababababababababababababababab.pack",
    ] {
        fs::write(tmp.join(name), b"left").unwrap();
    }

    let session = start(&repository).unwrap();

    let left: Vec<_> = fs::read_dir(&tmp)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(published_files(dir.path()), published);
    drop(session);
}

#[test]
fn tmp_is_not_touched_without_the_writer_lock() {
    let dir = tempfile::tempdir().unwrap();
    let chunks = noise_chunks(0..2);
    create(dir.path(), PACK_SIZE);
    let leftover = leave_tmp_file(dir.path());
    let other = LocalStorage::new(dir.path());
    let held = other.lock(LockName::Writer, LockMode::Exclusive).unwrap();
    assert!(held.is_some());

    let (repository, faults) = open_logged(dir.path());
    let before = faults.log().len();
    let refused = start(&repository).err();
    assert!(matches!(refused, Some(Error::Locked)), "{refused:?}");
    // The configuration is only read, to see that the repository is still there.
    let config_and_lock = [
        Op::OpenRead(ObjectName::Config),
        Op::Size(ObjectName::Config),
        Op::Read(ObjectName::Config),
        Op::Lock(LockName::Writer, LockMode::Exclusive),
    ];
    assert_eq!(faults.log()[before..], config_and_lock);
    assert_eq!(fs::read(&leftover).unwrap(), b"left");

    drop(held);
    let before = faults.log().len();
    back_up(&repository, "", &chunks).unwrap();
    assert_eq!(
        faults.log()[before..before + config_and_lock.len()],
        config_and_lock,
        "the lock is taken first"
    );
    assert!(!leftover.exists());
}

#[test]
fn lost_lock_prevents_commit() {
    let dir = tempfile::tempdir().unwrap();
    let healthy = create(dir.path(), PACK_SIZE);
    let chunks = noise_chunks(0..2);
    let earlier = back_up(&healthy, "", &chunks).unwrap();
    let (repository, faults) = open_logged(dir.path());
    let mut session = start(&repository).unwrap();
    let content = store(&mut session, "", &noise_chunks(2..4)).unwrap();
    faults.fail_confirm();

    let op = match session.commit(content, &CancelToken::default()) {
        Err(Error::Storage { op, .. }) => op,
        other => panic!("expected a storage error, got {other:?}"),
    };

    assert_eq!(op, StorageOp::ConfirmLock);
    // Nothing follows the failure, not even an unpublished manifest.
    assert_eq!(faults.log().last(), Some(&Op::Confirm));
    assert_eq!(backup_ids(&healthy), [earlier]);
    assert_eq!(read_chunks(&healthy, &earlier).unwrap(), chunks);
}

/// Tells the child process which repository to write to.
const CHILD_REPOSITORY: &str = "SKUGGA_TEST_CHILD_REPOSITORY";
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);

/// This test binary, running one test as another process. It is killed when dropped.
struct OtherProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Lines the child writes to stderr, which libtest itself does not use.
    lines: Receiver<String>,
}

impl OtherProcess {
    fn start(test: &str, repository: &Path) -> Self {
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD_REPOSITORY, repository)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = BufReader::new(child.stderr.take().unwrap());
        let (sender, lines) = mpsc::channel();
        // Ends when the child does.
        thread::spawn(move || {
            let lines = stderr.lines().map_while(Result::ok);
            lines.for_each(|line| drop(sender.send(line)));
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
        }
    }

    fn expect_line(&self, expected: &str) {
        let line = self.lines.recv_timeout(CHILD_TIMEOUT);
        assert_eq!(line.as_deref(), Ok(expected));
    }

    /// Lets the child continue and waits until it has ended successfully.
    fn finish(mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + CHILD_TIMEOUT;
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the child does not end");
            thread::sleep(Duration::from_millis(10));
        }
        let status = self.child.wait().unwrap();
        let output: Vec<_> = self.lines.iter().collect();
        assert!(status.success(), "{status}: {output:?}");
    }
}

impl Drop for OtherProcess {
    fn drop(&mut self) {
        // Fails if the child has already ended.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The child: holds a session open until stdin is closed, which also happens if the parent dies.
fn commit_when_told(root: &Path) {
    let repository = Repository::open(root).unwrap();
    let mut session = start(&repository).unwrap();
    let content = store(&mut session, "child", &noise_chunks(0..2)).unwrap();
    eprintln!("ready");
    io::stdin().read_line(&mut String::new()).unwrap();
    session.commit(content, &CancelToken::default()).unwrap();
}

#[test]
fn second_writer_is_refused() {
    if let Some(root) = env::var_os(CHILD_REPOSITORY) {
        return commit_when_told(Path::new(&root));
    }
    let dir = tempfile::tempdir().unwrap();
    let repository = create(dir.path(), PACK_SIZE);
    let first = OtherProcess::start("second_writer_is_refused", dir.path());
    first.expect_line("ready");

    let started = Instant::now();
    let refused = start(&repository).err();
    let elapsed = started.elapsed();

    assert!(matches!(refused, Some(Error::Locked)), "{refused:?}");
    assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    assert_eq!(backup_ids(&repository), []);

    first.finish();
    let [id] = backup_ids(&repository)[..] else {
        panic!("the first session did not commit");
    };
    let chunks = read_chunks(&repository, &id).unwrap();
    assert_eq!(chunks, noise_chunks(0..2));
    // The lock went with the process.
    start(&repository).unwrap();
}

/// What a share leaves at its path when it is unmounted.
#[derive(Debug, Clone, Copy)]
enum Replacement {
    EmptyMountPoint,
    OtherRepository,
}

/// Moves the repository away, as if its share was unmounted. Returns what is there instead.
fn replace(root: &Path, replacement: Replacement) -> BTreeSet<PathBuf> {
    fs::rename(root, root.with_extension("gone")).unwrap();
    fs::create_dir(root).unwrap();
    if let Replacement::OtherRepository = replacement {
        create(root, PACK_SIZE);
        // Taking a lock would create this again.
        fs::remove_dir_all(root.join("locks")).unwrap();
    }
    tree(root)
}

/// The paths of all files and directories below `root`.
fn tree(root: &Path) -> BTreeSet<PathBuf> {
    let entries = fs::read_dir(root).unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    paths
        .flat_map(|path| {
            let below = if path.is_dir() {
                tree(&path)
            } else {
                BTreeSet::new()
            };
            below.into_iter().chain([path])
        })
        .collect()
}

#[test]
fn nothing_is_read_or_created_in_place_of_a_vanished_repository() {
    for replacement in [Replacement::EmptyMountPoint, Replacement::OtherRepository] {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("repository");
        let repository = create(&root, PACK_SIZE);
        let id = back_up(&repository, "", &noise_chunks(0..2)).unwrap();
        let before = replace(&root, replacement);

        let results = [
            start(&repository).map(drop),
            repository.rebuild_index(&CancelToken::default()).map(drop),
            repository.backups().map(drop),
            repository.reader().map(drop),
            repository.manifest(&id).map(drop),
        ];

        for (number, result) in results.into_iter().enumerate() {
            let lost = matches!(result, Err(Error::Storage { .. }));
            assert!(lost, "{replacement:?}, call {number}: {result:?}");
        }
        assert_eq!(tree(&root), before, "{replacement:?}");
    }
}

// Windows refuses to rename a directory that holds open files.
#[cfg(unix)]
#[test]
fn commit_is_refused_after_the_repository_vanished() {
    for replacement in [Replacement::EmptyMountPoint, Replacement::OtherRepository] {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("repository");
        let repository = create(&root, PACK_SIZE);
        let mut session = start(&repository).unwrap();
        replace(&root, replacement);
        // Everything the backup needs is stored in the wrong place.
        let content = store(&mut session, "", &noise_chunks(0..2)).unwrap();

        let result = session.commit(content, &CancelToken::default());

        let lost = matches!(result, Err(Error::Storage { .. }));
        assert!(lost, "{replacement:?}: {result:?}");
        assert!(!root.join("manifests").exists(), "{replacement:?}");
    }
}
