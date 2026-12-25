//! Others who use the repository while it is pruned (repository-maintenance FR-23, BR-04).
//!
//! A lock belongs to an open file, so a second [`Repository`] in this process is refused like one
//! in another process.

mod common;

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use imgtool_repo::reader::BlobReader;
use imgtool_repo::storage::{LockMode, LockName};
use imgtool_repo::verify::VerifyOptions;
use imgtool_repo::{Error, Repository, cancel::CancelToken};

use common::child::{Child, run_as_child};
use common::everything::{Everything, Recorded};
use common::fault_storage::Op;
use common::fixture::{back_up, backup_ids, noise_chunks, read_chunks, read_from};
use common::hooked::open_hooked;
use common::pruned::prune;
use common::verified::open_logged;

/// What somebody else did, if a lock did not keep it from that.
type Outcome = Result<(), Error>;
/// Takes the repository and the backups that it had before.
type Operation = fn(&Path, &[Recorded]) -> Outcome;

/// Some of these are in packs that are deleted, or repacked.
fn new_chunks() -> Vec<Vec<u8>> {
    [0..2, 4..6, 31..32, 50..52, 90..91]
        .into_iter()
        .flat_map(noise_chunks)
        .collect()
}

fn make_backup(root: &Path, _: &[Recorded]) -> Outcome {
    let (repository, _) = open_logged(root);
    let id = back_up(&repository, "new", &new_chunks())?;
    assert!(read_chunks(&repository, &id).unwrap() == new_chunks());
    Ok(())
}

fn restore(root: &Path, backups: &[Recorded]) -> Outcome {
    let repository = Repository::open(root).unwrap();
    for (id, chunks) in backups {
        assert!(read_chunks(&repository, id)? == *chunks, "{id}");
    }
    Ok(())
}

fn verify(root: &Path, _: &[Recorded]) -> Outcome {
    let repository = Repository::open(root).unwrap();
    let report = repository.verify(&VerifyOptions::default(), &CancelToken::default())?;
    // The bad copy that the scenario has is a warning.
    assert!(!report.findings.iter().any(|it| it.is_damage), "{report:?}");
    Ok(())
}

fn prune_again(root: &Path, _: &[Recorded]) -> Outcome {
    prune(&open_logged(root).0).map(drop)
}

/// Calls the operation before call `call_at` of a prune. Returns the number of calls and whether
/// it was refused.
fn prune_beside(scenario: &Everything, operation: Operation, call_at: usize) -> (usize, bool) {
    let case = format!("before call {call_at}");
    let dir = scenario.copy();
    let calls = Arc::new(AtomicUsize::new(0));
    let is_locked = Arc::new(Mutex::new(false));
    let (counter, refused) = (Arc::clone(&calls), Arc::clone(&is_locked));
    let (root, backups) = (dir.path().to_owned(), scenario.backups().to_vec());
    let repository = open_hooked(dir.path(), move |call| {
        counter.fetch_add(1, Ordering::Relaxed);
        if call == call_at {
            let result = operation(&root, &backups);
            let is_expected = matches!(result, Ok(()) | Err(Error::Locked));
            assert!(is_expected, "before call {call}: {result:?}");
            *refused.lock().unwrap() = result.is_err();
        }
    });

    prune(&repository).unwrap();

    let old: Vec<_> = scenario.backups().iter().map(|(id, _)| *id).collect();
    let (repository, _) = open_logged(dir.path());
    let mut new = backup_ids(&repository);
    new.retain(|id| !old.contains(id));
    for id in &new {
        assert!(
            read_chunks(&repository, id).unwrap() == new_chunks(),
            "{case}"
        );
    }
    repository.forget(&new).unwrap();
    scenario.check(dir.path(), &case);
    scenario.check_repeated(dir.path(), &case);
    let is_locked = *is_locked.lock().unwrap();
    (calls.load(Ordering::Relaxed), is_locked)
}

/// Returns for each call whether the operation was refused before it.
fn prune_beside_everywhere(operation: Operation) -> Vec<bool> {
    let scenario = Everything::new();
    let (calls, _) = prune_beside(&scenario, operation, usize::MAX);
    let run = |call_at| prune_beside(&scenario, operation, call_at).1;
    (0..calls).map(run).collect()
}

/// The number of calls of the storage until this has the writer lock.
fn calls_until_lock(scenario: &Everything, run: impl Fn(&Repository)) -> usize {
    let dir = scenario.copy();
    let (repository, faults) = open_logged(dir.path());
    let opened = faults.log().len();
    run(&repository);
    let lock = Op::Lock(LockName::Writer, LockMode::Exclusive);
    let position = faults.log()[opened..].iter().position(|op| *op == lock);
    position.unwrap() + 1
}

/// Only what starts before prune has its lock is not refused.
fn check_writer(operation: Operation) {
    let locked = calls_until_lock(&Everything::new(), |it| drop(prune(it).unwrap()));
    let refused = prune_beside_everywhere(operation);
    let expected: Vec<_> = (0..refused.len()).map(|call| call >= locked).collect();
    assert_eq!(refused, expected);
}

/// It is refused during the sweep only, which comes after the mark and before the repack.
fn check_reader(operation: Operation) {
    let refused = prune_beside_everywhere(operation);
    let first = refused.iter().position(|&is_refused| is_refused).unwrap();
    let last = refused.iter().rposition(|&is_refused| is_refused).unwrap();
    assert!(first > 0 && last + 1 < refused.len(), "{refused:?}");
    assert!(!refused[first..last].contains(&false), "{refused:?}");
}

#[test]
fn backup_beside_prune_is_refused_or_complete() {
    check_writer(make_backup);
}

#[test]
fn second_prune_beside_prune_is_refused_or_complete() {
    check_writer(prune_again);
}

#[test]
fn restore_beside_prune_is_refused_or_complete() {
    check_reader(restore);
}

#[test]
fn verify_beside_prune_is_refused_or_clean() {
    check_reader(verify);
}

/// The child: tries everything and writes whether each was refused.
fn try_everything(root: &Path) {
    let repository = Repository::open(root).unwrap();
    let read_all = || {
        // The parent checks the content.
        let mut backups = repository.backups()?.valid.into_iter();
        backups.try_for_each(|backup| read_chunks(&repository, &backup.id).map(drop))
    };
    let outcomes = [
        make_backup(root, &[]),
        prune_again(root, &[]),
        read_all(),
        verify(root, &[]),
    ];
    let refused = outcomes.map(|outcome| match outcome {
        Ok(()) => false,
        Err(Error::Locked) => true,
        Err(error) => panic!("{error:?}"),
    });
    eprintln!("{refused:?}");
    io::stdin().read_line(&mut String::new()).unwrap();
}

#[test]
fn another_process_is_refused_beside_prune() {
    const TEST: &str = "another_process_is_refused_beside_prune";
    run_as_child(try_everything);
    let scenario = Everything::new();
    let dir = scenario.copy();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (lines, root) = (Arc::clone(&seen), dir.path().to_owned());
    let repository = open_hooked(dir.path(), move |call| {
        // The first of these is after the lock was taken.
        if call % 10 == 5 {
            let child = Child::start(TEST, &root);
            let line = child.line();
            lines.lock().unwrap().push(line);
            child.finish();
        }
    });

    prune(&repository).unwrap();

    let seen = seen.lock().unwrap();
    let is_known = |line: &String| {
        let readers = ["[true, true, false, false]", "[true, true, true, true]"];
        readers.contains(&line.as_str())
    };
    assert!(seen.iter().all(is_known), "{seen:?}");
    assert!(seen.iter().any(|line| line.ends_with("true]")), "{seen:?}");
    assert!(seen.iter().any(|line| line.ends_with("false]")), "{seen:?}");
    scenario.check(dir.path(), "after");
    scenario.check_repeated(dir.path(), "after");
}

fn expect_content(repository: &Repository, reader: &BlobReader<'_>, backups: &[Recorded]) {
    for (id, chunks) in backups {
        let manifest = repository.manifest(id).unwrap();
        assert!(read_from(reader, &manifest).unwrap() == *chunks, "{id}");
    }
}

/// Another user who opens a reader and reads all backups when told to.
struct OpenReader {
    read: mpsc::Sender<()>,
    thread: JoinHandle<()>,
}

impl OpenReader {
    /// Returns `None` if that is refused.
    fn open(root: &Path, backups: &[Recorded]) -> Option<Self> {
        let (root, backups) = (root.to_owned(), backups.to_vec());
        let (read, when_told) = mpsc::channel();
        let (opened, is_open) = mpsc::channel();
        let thread = thread::spawn(move || {
            let repository = Repository::open(&root).unwrap();
            let reader = match repository.reader() {
                Ok(reader) => reader,
                Err(Error::Locked) => return opened.send(false).unwrap(),
                Err(error) => panic!("{error:?}"),
            };
            opened.send(true).unwrap();
            when_told.recv().unwrap();
            expect_content(&repository, &reader, &backups);
        });
        is_open.recv().unwrap().then_some(Self { read, thread })
    }

    fn read_all(self) {
        self.read.send(()).unwrap();
        self.thread.join().unwrap();
    }
}

/// Returns the number of calls, and whether the reader kept the sweep from happening.
fn prune_beside_open_reader(scenario: &Everything, open_at: usize) -> (usize, bool) {
    let dir = scenario.copy();
    let calls = Arc::new(AtomicUsize::new(0));
    let reader = Arc::new(Mutex::new(None));
    let (counter, slot) = (Arc::clone(&calls), Arc::clone(&reader));
    let (root, backups) = (dir.path().to_owned(), scenario.backups().to_vec());
    let repository = open_hooked(dir.path(), move |call| {
        counter.fetch_add(1, Ordering::Relaxed);
        if call == open_at {
            *slot.lock().unwrap() = OpenReader::open(&root, &backups);
        }
    });

    let report = prune(&repository).unwrap();

    let reader = reader.lock().unwrap().take();
    assert!(reader.is_some() || !report.is_sweep_skipped, "{open_at}");
    assert_eq!(
        report.deleted.is_empty(),
        report.is_sweep_skipped,
        "{open_at}"
    );
    if let Some(reader) = reader {
        reader.read_all();
    }
    let case = format!("reader opened before call {open_at}");
    scenario.check(dir.path(), &case);
    (calls.load(Ordering::Relaxed), report.is_sweep_skipped)
}

/// Also the packs that were repacked are still there.
#[test]
fn reader_that_was_opened_before_reads_everything_after_prune() {
    let scenario = Everything::new();
    let (calls, is_skipped) = prune_beside_open_reader(&scenario, usize::MAX);
    assert!(!is_skipped);
    let run = |open_at| prune_beside_open_reader(&scenario, open_at).1;
    let skipped: Vec<_> = (0..calls).map(run).collect();
    let first_later = skipped.iter().position(|is_skipped| !is_skipped).unwrap();
    assert!(first_later > 10, "{skipped:?}");
    assert!(!skipped[first_later..].contains(&true), "{skipped:?}");
}

/// Prunes before call `prune_at` of a backup. Returns the number of calls and whether that was
/// refused.
fn back_up_beside_prune(scenario: &Everything, prune_at: usize) -> (usize, bool) {
    let dir = scenario.copy();
    let calls = Arc::new(AtomicUsize::new(0));
    let refused = Arc::new(AtomicUsize::new(0));
    let (counter, refusals, root) = (
        Arc::clone(&calls),
        Arc::clone(&refused),
        dir.path().to_owned(),
    );
    let repository = open_hooked(dir.path(), move |call| {
        counter.fetch_add(1, Ordering::Relaxed);
        if call != prune_at {
            return;
        }
        match prune(&open_logged(&root).0) {
            Ok(_) => {}
            Err(Error::Locked) => drop(refusals.fetch_add(1, Ordering::Relaxed)),
            Err(error) => panic!("{prune_at}: {error:?}"),
        }
    });

    let new = back_up(&repository, "new", &new_chunks()).unwrap();

    let (repository, _) = open_logged(dir.path());
    let chunks = read_chunks(&repository, &new).unwrap();
    assert!(chunks == new_chunks(), "{prune_at}");
    repository.forget(&[new]).unwrap();
    scenario.check(dir.path(), &format!("prune before call {prune_at}"));
    let is_refused = refused.load(Ordering::Relaxed) == 1;
    (calls.load(Ordering::Relaxed), is_refused)
}

#[test]
fn prune_beside_a_running_backup_is_refused() {
    let scenario = Everything::new();
    let (calls, _) = back_up_beside_prune(&scenario, usize::MAX);
    let run = |prune_at| back_up_beside_prune(&scenario, prune_at).1;
    let refused: Vec<_> = (0..calls).map(run).collect();
    let locked = calls_until_lock(&scenario, |it| {
        back_up(it, "new", &new_chunks()).unwrap();
    });
    let expected: Vec<_> = (0..calls).map(|call| call >= locked).collect();
    assert_eq!(refused, expected);
}
