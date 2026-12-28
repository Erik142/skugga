//! Which directories the operating system is asked to flush, and when (windows-storage FR-03).

mod common;

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use skugga_format::header::ObjectId;
use skugga_repo::Repository;
use skugga_repo::storage::{
    DirectoryFlush, FlushError, ListedObject, LocalStorage, LockHandle, LockMode, LockName,
    ObjectKind, ObjectName, ReadFile, Storage, SystemFlush, TmpFile,
};

use common::everything::Everything;
use common::fixture::{back_up, noise_chunks};
use common::pruned::prune;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Published(ObjectName),
    Removed(ObjectName),
    Flushed(PathBuf),
}
use Event::*;

#[derive(Debug, Clone, Default)]
struct Log(Arc<Mutex<Vec<Event>>>);

impl Log {
    fn add(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }

    fn take(&self) -> Vec<Event> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// Flushes for real, and records what succeeded.
#[derive(Debug)]
struct RecordingFlush(Log);

impl DirectoryFlush for RecordingFlush {
    fn flush(&self, directory: &Path) -> Result<(), FlushError> {
        SystemFlush.flush(directory)?;
        self.0.add(Flushed(directory.to_owned()));
        Ok(())
    }
}

/// Local storage that records which names change.
#[derive(Debug)]
struct RecordingStorage {
    inner: LocalStorage,
    log: Log,
}

impl Storage for RecordingStorage {
    fn create_tmp(&self, id: &ObjectId) -> io::Result<Box<dyn TmpFile>> {
        self.inner.create_tmp(id)
    }

    fn publish(&self, tmp: &ObjectId, name: &ObjectName) -> io::Result<()> {
        self.inner.publish(tmp, name)?;
        self.log.add(Published(*name));
        Ok(())
    }

    fn sync_published(&self, name: &ObjectName) -> io::Result<()> {
        self.inner.sync_published(name)
    }

    fn sync_names(&self, names: &[ObjectName]) -> io::Result<()> {
        self.inner.sync_names(names)
    }

    fn lacks_durable_names(&self) -> bool {
        self.inner.lacks_durable_names()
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
        self.inner.remove(name)?;
        self.log.add(Removed(*name));
        Ok(())
    }

    fn clear_tmp(&self) -> io::Result<()> {
        self.inner.clear_tmp()
    }

    fn lock(&self, name: LockName, mode: LockMode) -> io::Result<Option<Box<dyn LockHandle>>> {
        self.inner.lock(name, mode)
    }
}

/// What has to be durable before the next one starts. A backup may publish packs and index files
/// in one step, because they only count once there is a manifest; a prune relies on each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    StoreData,
    Publish(&'static str),
    Remove(&'static str),
}

const fn kind(name: &ObjectName) -> &'static str {
    match name {
        ObjectName::Config => "config",
        ObjectName::Pack(_) => "pack",
        ObjectName::Index(_) => "index",
        ObjectName::Manifest(_) => "manifest",
        ObjectName::Tombstone(_) => "tombstone",
        ObjectName::Tmp(_) => "tmp",
    }
}

fn step(event: &Event, is_backup: bool) -> Option<(Step, ObjectName)> {
    match event {
        Published(name @ (ObjectName::Pack(_) | ObjectName::Index(_))) if is_backup => {
            Some((Step::StoreData, *name))
        }
        Published(name) => Some((Step::Publish(kind(name)), *name)),
        Removed(name) => Some((Step::Remove(kind(name)), *name)),
        Flushed(_) => None,
    }
}

fn directories_above(root: &Path, name: &ObjectName) -> Vec<PathBuf> {
    let mut path = root.to_owned();
    path.extend(name.to_string().split('/'));
    let above = path.ancestors().skip(1);
    let inside = above.take_while(|dir| dir.starts_with(root));
    inside.map(Path::to_owned).collect()
}

/// The directories above names that changed, unless they were flushed since.
#[derive(Default)]
struct Unflushed(BTreeSet<PathBuf>);

impl Unflushed {
    fn expect_none(&self, moment: &str) -> Result<(), String> {
        match self.0.is_empty() {
            true => Ok(()),
            false => Err(format!("{moment}: not flushed: {:?}", self.0)),
        }
    }

    fn remove(&mut self, flushed: &Path, root: &Path) -> Result<(), String> {
        self.0.remove(flushed);
        if flushed == root {
            self.expect_none("repository directory")?;
        }
        Ok(())
    }
}

/// Checks that the directories above all names of a step are flushed before the next step and
/// before the end, and the repository directory after the others.
fn check(log: &[Event], root: &Path, is_backup: bool) -> Result<(), String> {
    let mut unflushed = Unflushed::default();
    let mut current = None;
    for event in log {
        if let Flushed(directory) = event {
            unflushed.remove(directory, root)?;
        }
        let Some((step, name)) = step(event, is_backup) else {
            continue;
        };
        if current != Some(step) {
            unflushed.expect_none(&format!("{step:?} after {current:?}"))?;
        }
        current = Some(step);
        unflushed.0.extend(directories_above(root, &name));
    }
    unflushed.expect_none("end")
}

/// The checks above would notice a directory that is never flushed, and a wrong order.
fn assert_faults_are_noticed(log: &[Event], root: &Path, is_backup: bool) {
    let changed = log.iter().filter_map(|event| step(event, is_backup));
    let above = changed.flat_map(|(_, name)| directories_above(root, &name));
    for directory in above.collect::<BTreeSet<_>>() {
        let mut wrong = log.to_vec();
        wrong.retain(|event| *event != Flushed(directory.clone()));
        let checked = check(&wrong, root, is_backup);
        assert!(checked.is_err(), "without {directory:?}");
    }
    let mut wrong = log.to_vec();
    let is_flush = |event: &Event| matches!(event, Flushed(_));
    for flushes in wrong.chunk_by_mut(|a, b| is_flush(a) && is_flush(b)) {
        flushes.reverse();
    }
    assert!(check(&wrong, root, is_backup).is_err(), "reversed");
}

/// This counts for Windows only if it runs there, because the flushes are those of the system.
#[test]
fn names_are_flushed_on_windows() {
    let scenario = Everything::new();
    let dir = scenario.copy();
    let root = dir.path();
    let log = Log::default();
    let flush = RecordingFlush(log.clone());
    let storage = RecordingStorage {
        inner: LocalStorage::new(root).with_directory_flush(Box::new(flush)),
        log: log.clone(),
    };
    let repository = Repository::open_in(Box::new(storage)).unwrap();

    let backup = back_up(&repository, "", &noise_chunks(70..75)).unwrap();
    let backed_up = log.take();
    repository.forget(&[backup]).unwrap();
    let forgot = log.take();
    let report = prune(&repository).unwrap();
    let pruned = log.take();

    for (name, log) in [
        ("backup", &backed_up),
        ("forget", &forgot),
        ("prune", &pruned),
    ] {
        let is_backup = name == "backup";
        assert_eq!(check(log, root, is_backup), Ok(()), "{name}");
        assert_faults_are_noticed(log, root, is_backup);
    }
    assert!(backed_up.contains(&Published(ObjectName::Manifest(backup))));
    assert!(forgot.contains(&Removed(ObjectName::Manifest(backup))));
    assert_eq!(report.deleted, scenario.expected.deleted);
    let is_done = |kind_name: &str, is_removal: bool| {
        pruned.iter().any(|event| match event {
            Published(name) => !is_removal && kind(name) == kind_name,
            Removed(name) => is_removal && kind(name) == kind_name,
            Flushed(_) => false,
        })
    };
    for kind_name in ["pack", "index", "tombstone"] {
        assert!(is_done(kind_name, true), "no {kind_name} removed");
        assert!(is_done(kind_name, false), "no {kind_name} published");
    }
    // The file system of the test offers all of it.
    assert!(!repository.lacks_durable_names());
}
