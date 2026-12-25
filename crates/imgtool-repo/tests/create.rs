//! Creating and opening a repository (FR-01, FR-02, FR-03, BR-02).

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::SystemTime;

use imgtool_format::Feature;
use imgtool_format::config::DEFAULT_PACK_SIZE;
use imgtool_format::header::{ObjectId, TRAILER_LEN, seal};
use imgtool_repo::storage::{
    ListedObject, LocalStorage, LockHandle, LockMode, LockName, ObjectKind, ObjectName, ReadFile,
    Storage, TmpFile,
};
use imgtool_repo::{CreateOptions, Error, Repository};

const KIB: u32 = 1024;

fn options(chunk_size: u32) -> CreateOptions {
    CreateOptions {
        chunk_size,
        ..CreateOptions::default()
    }
}

/// Creates a repository, replaces `repo.cfg` by what `change` makes of it, and opens it.
fn open_changed(change: impl FnOnce(&mut Vec<u8>)) -> Result<Repository, Error> {
    let dir = tempfile::tempdir().unwrap();
    Repository::create(dir.path(), &CreateOptions::default()).unwrap();
    let path = dir.path().join("repo.cfg");
    let mut file = fs::read(&path).unwrap();
    change(&mut file);
    fs::write(&path, file).unwrap();
    Repository::open(dir.path())
}

fn reseal(file: &mut Vec<u8>) {
    file.truncate(file.len() - TRAILER_LEN);
    seal(file);
}

/// Inserts an empty section with an unknown tag before the trailer.
fn add_unknown_section(file: &mut Vec<u8>, flags: u8) {
    file.truncate(file.len() - TRAILER_LEN);
    file.extend_from_slice(&[0xff, 0xff, flags, 0, 0, 0, 0, 0]);
    file.extend_from_slice(&[0; 8]);
    seal(file);
}

fn unsupported(result: Result<Repository, Error>) -> Feature {
    match result {
        Err(Error::Unsupported { what }) => what,
        other => panic!("expected Unsupported, got {other:?}"),
    }
}

fn assert_config_corrupt(result: Result<Repository, Error>) {
    assert!(
        matches!(
            result,
            Err(Error::Corrupt {
                object: ObjectName::Config,
                ..
            })
        ),
        "{result:?}"
    );
}

#[test]
fn creates_repository_that_opens() {
    let parent = tempfile::tempdir().unwrap();
    let empty = parent.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let absent = parent.path().join("absent");

    for (path, chunk_size) in [(&empty, 64 * KIB), (&absent, 4096 * KIB)] {
        let created = Repository::create(path, &options(chunk_size)).unwrap();
        let opened = Repository::open(path).unwrap();
        assert_eq!(opened.id(), created.id());
        assert_eq!(opened.chunk_size(), chunk_size);
    }

    let ids = [&empty, &absent].map(|path| Repository::open(path).unwrap().id());
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn default_chunk_size_is_256_kib() {
    let dir = tempfile::tempdir().unwrap();
    Repository::create(dir.path(), &CreateOptions::default()).unwrap();
    let opened = Repository::open(dir.path()).unwrap();
    assert_eq!(opened.chunk_size(), 256 * KIB);
}

#[test]
fn refuses_create_in_nonempty_directory() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("file"), b"content").unwrap();

    let result = Repository::create(dir.path(), &CreateOptions::default());

    assert!(matches!(result, Err(Error::NotEmpty)), "{result:?}");
    let names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["file"]);
    assert_eq!(fs::read(dir.path().join("file")).unwrap(), b"content");
}

#[test]
fn refuses_create_where_a_file_is() {
    let parent = tempfile::tempdir().unwrap();
    let file = parent.path().join("file");
    fs::write(&file, b"content").unwrap();
    for path in [&file, &file.join("below")] {
        let result = Repository::create(path, &CreateOptions::default());
        let refused = matches!(result, Err(Error::InvalidArgument { .. }));
        assert!(refused, "{path:?}: {result:?}");
    }
    assert_eq!(fs::read(&file).unwrap(), b"content");
}

#[test]
fn rejects_chunk_size_outside_limits() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("repository");
    for chunk_size in [32 * KIB, 65_537, 8192 * KIB] {
        let result = Repository::create(&path, &options(chunk_size));
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{chunk_size}: {result:?}"
        );
        assert!(!path.exists(), "{chunk_size}");
    }
}

#[test]
fn rejects_pack_size_above_one_gib() {
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("repository");
    let options = CreateOptions {
        target_pack_size: (1 << 30) + 1,
        ..CreateOptions::default()
    };
    let result = Repository::create(&path, &options);
    assert!(matches!(result, Err(Error::InvalidArgument { .. })));
    assert!(!path.exists());
}

#[test]
fn refuses_unknown_major_or_incompatible_flag() {
    let major = open_changed(|file| {
        file[8] = 2;
        reseal(file);
    });
    let flag = open_changed(|file| {
        file[52] = 4;
        reseal(file);
    });
    // Another major version may end its files differently.
    let major_without_trailer = open_changed(|file| {
        file[8] = 2;
        file.truncate(100);
    });

    assert_eq!(unsupported(major), Feature::MajorVersion(2));
    assert_eq!(unsupported(flag), Feature::IncompatibleFlags(4));
    assert_eq!(unsupported(major_without_trailer), Feature::MajorVersion(2));
}

#[test]
fn directory_without_config_is_not_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, b"").unwrap();
    for path in [dir.path(), &dir.path().join("absent"), &file] {
        let result = Repository::open(path);
        assert!(matches!(result, Err(Error::NotARepository)), "{result:?}");
    }
}

#[test]
fn damaged_config_is_corrupt() {
    assert_config_corrupt(open_changed(|file| file[90] ^= 1));
    assert_config_corrupt(open_changed(|file| file.truncate(100)));
    assert_config_corrupt(open_changed(Vec::clear));
    assert_config_corrupt(open_changed(|file| file.resize(64 * 1024 + 1, 0)));
}

#[test]
fn unknown_critical_config_section_is_rejected() {
    let critical = open_changed(|file| add_unknown_section(file, 1));
    let optional = open_changed(|file| add_unknown_section(file, 0));
    assert_eq!(unsupported(critical), Feature::Section(0xffff));
    assert_eq!(optional.unwrap().chunk_size(), 256 * KIB);
}

#[test]
fn opens_without_optional_directories() {
    let dir = tempfile::tempdir().unwrap();
    let created = Repository::create(dir.path(), &CreateOptions::default()).unwrap();
    for name in ["tmp", "locks", "keys", "tombstones"] {
        let path = dir.path().join(name);
        if path.exists() {
            fs::remove_dir_all(path).unwrap();
        }
    }
    assert_eq!(Repository::open(dir.path()).unwrap().id(), created.id());
}

#[test]
fn publishing_onto_an_existing_name_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(dir.path());
    let id = ObjectId::from_bytes([7; 16]);
    for name in [ObjectName::Config, ObjectName::Pack(id)] {
        for (content, published) in [(b"first ", true), (b"second", false)] {
            let mut tmp = storage.create_tmp(&id).unwrap();
            tmp.write_all(content).unwrap();
            tmp.sync().unwrap();
            drop(tmp);
            let result = storage.publish(&id, &name);
            assert_eq!(result.is_ok(), published, "{name}: {result:?}");
        }
        let file = dir.path().join(name.to_string());
        assert_eq!(fs::read(file).unwrap(), b"first ");
        storage.remove(&ObjectName::Tmp(id)).unwrap();
    }
}

#[test]
fn config_is_flushed_and_then_published_last() {
    let dir = tempfile::tempdir().unwrap();
    let log = Log::default();
    let storage = RecordingStorage {
        inner: LocalStorage::new(dir.path()),
        log: log.clone(),
    };
    let options = CreateOptions {
        target_pack_size: DEFAULT_PACK_SIZE,
        chunk_size: 64 * KIB,
        ..CreateOptions::default()
    };

    let created = Repository::create_in(Box::new(storage), &options).unwrap();

    let expected = [
        "lock",
        "create",
        "write",
        "sync",
        "publish repo.cfg",
        "sync repo.cfg",
        "sync names",
    ];
    assert_eq!(*log.0.lock().unwrap(), expected);
    assert_eq!(Repository::open(dir.path()).unwrap().id(), created.id());
}

/// Lets several threads create a repository in `path` at the same moment.
fn create_concurrently(path: &Path) -> Vec<Result<Repository, Error>> {
    const THREADS: usize = 4;
    let barrier = Barrier::new(THREADS);
    let create = || {
        barrier.wait();
        Repository::create(path, &options(64 * KIB))
    };
    thread::scope(|scope| {
        let threads: Vec<_> = (0..THREADS).map(|_| scope.spawn(create)).collect();
        threads.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

#[test]
fn concurrent_creation_has_one_winner() {
    for round in 0..100 {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("repository");
        if round % 2 == 0 {
            fs::create_dir(&path).unwrap();
        }

        let (created, refused): (Vec<_>, Vec<_>) = create_concurrently(&path)
            .into_iter()
            .partition(Result::is_ok);

        assert_eq!(created.len(), 1, "round {round}: {created:?} {refused:?}");
        for result in &refused {
            assert!(
                matches!(result, Err(Error::NotEmpty | Error::Locked)),
                "round {round}: {result:?}"
            );
        }
        let winner = created[0].as_ref().unwrap().id();
        assert_eq!(Repository::open(&path).unwrap().id(), winner);
        let leftovers = LocalStorage::new(&path).list(ObjectKind::Tmp).unwrap();
        assert_eq!(leftovers, [], "round {round}");
    }
}

#[test]
fn creation_requires_the_writer_lock_and_no_existing_config() {
    let dir = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(dir.path());
    let create = || {
        let storage = LocalStorage::new(dir.path());
        Repository::create_in(Box::new(storage), &CreateOptions::default())
    };

    let lock = storage.lock(LockName::Writer, LockMode::Exclusive).unwrap();
    assert!(lock.is_some());
    let locked = create();
    assert!(matches!(locked, Err(Error::Locked)), "{locked:?}");
    assert!(!dir.path().join("repo.cfg").exists());
    drop(lock);

    let created = create().unwrap();
    let second = create();
    assert!(matches!(second, Err(Error::NotEmpty)), "{second:?}");
    assert_eq!(Repository::open(dir.path()).unwrap().id(), created.id());
    assert_eq!(storage.list(ObjectKind::Tmp).unwrap(), []);
}

#[derive(Debug, Clone, Default)]
struct Log(Arc<Mutex<Vec<String>>>);

impl Log {
    fn add(&self, operation: impl Into<String>) {
        self.0.lock().unwrap().push(operation.into());
    }
}

/// Local storage that records every changing operation.
#[derive(Debug)]
struct RecordingStorage {
    inner: LocalStorage,
    log: Log,
}

struct RecordingTmpFile {
    inner: Box<dyn TmpFile>,
    log: Log,
}

impl Storage for RecordingStorage {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        self.log.add("create");
        Ok(Box::new(RecordingTmpFile {
            inner: self.inner.create_tmp(id)?,
            log: self.log.clone(),
        }))
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        self.log.add(format!("publish {name}"));
        self.inner.publish(tmp, name)
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.log.add(format!("sync {name}"));
        self.inner.sync_published(name)
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        self.log.add("sync names");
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
        self.log.add(format!("remove {name}"));
        self.inner.remove(name)
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.log.add("lock");
        self.inner.lock(name, mode)
    }
}

impl Write for RecordingTmpFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.log.add("write");
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl TmpFile for RecordingTmpFile {
    fn sync(&mut self) -> io::Result<()> {
        self.log.add("sync");
        self.inner.sync()
    }
}
