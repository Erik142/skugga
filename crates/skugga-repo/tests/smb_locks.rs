//! Locks between processes, on a local disk and over SMB (windows-storage FR-07, FR-08). On other
//! systems than Windows, only the local half runs.

mod common;
#[cfg(windows)]
#[path = "common/share.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod share;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use std::{env, io, thread};

use skugga_repo::cancel::CancelToken;
use skugga_repo::{Error, Repository};
use tempfile::TempDir;

use common::child::{Child, run_as_child};
use common::fixture::{backup_ids, create, noise, noise_chunks, read_chunks, store};
use common::hooked::open_hooked;
use common::scenario::{OPTIONS, Scenario, second_chunks};

const KILLS: usize = 20;
/// More than most calls of the storage take.
const MAX_DELAY_US: u64 = 6000;
/// How long the lock of a killed process may stay.
const FREE_LIMIT: Duration = Duration::from_secs(5);
const HOLDING: &str = "holding";
const DONE: &str = "done";
/// Repeats the choices of an earlier run. The exact moments still depend on the machine.
const SEED: &str = "SKUGGA_TEST_SEED";

/// Calls `test` with the path of a new directory, and on Windows also with that of a share of
/// another one.
fn on_each_path(new_directory: impl Fn() -> TempDir, test: impl Fn(&str, &Path)) {
    test("local", new_directory().path());
    #[cfg(windows)]
    {
        let directory = new_directory();
        test("share", share::Share::new(directory.path()).path());
    }
}

fn wait_for_parent() {
    io::stdin().read_line(&mut String::new()).unwrap();
}

/// The first writer: commits once its input ends.
fn hold_a_session(root: &Path) {
    let repository = Repository::open(root).unwrap();
    let mut session = repository.start_session(&OPTIONS).unwrap();
    let content = store(&mut session, "first", &noise_chunks(0..3)).unwrap();
    eprintln!("{HOLDING}");
    wait_for_parent();
    session.commit(content, &CancelToken::default()).unwrap();
}

#[test]
fn second_windows_writer_is_refused() {
    run_as_child(hold_a_session);
    let new_directory = || tempfile::tempdir().unwrap();
    on_each_path(new_directory, |place, root| {
        let repository = create(root, 0);
        let first = Child::start("second_windows_writer_is_refused", root);
        assert_eq!(first.line(), HOLDING, "{place}");

        let start = Instant::now();
        let second = repository.start_session(&OPTIONS).err();
        let taken = start.elapsed();

        assert!(matches!(second, Some(Error::Locked)), "{place}: {second:?}");
        assert!(taken < Duration::from_secs(1), "{place}: {taken:?}");
        first.finish();
        let backups = backup_ids(&repository);
        assert_eq!(backups.len(), 1, "{place}");
        let chunks = read_chunks(&repository, &backups[0]).unwrap();
        assert!(chunks == noise_chunks(0..3), "{place}");
    });
}

/// The child: makes the second backup, and writes a line to stderr before each call of the storage
/// while it has the lock, and at the end. Then it waits to be killed, or for the parent to die.
fn write_until_killed(root: &Path) {
    static HAS_LOCK: AtomicBool = AtomicBool::new(false);
    let repository = open_hooked(root, |call| {
        if HAS_LOCK.load(Ordering::Relaxed) {
            eprintln!("{call}");
        }
    });
    let mut session = repository.start_session(&OPTIONS).unwrap();
    HAS_LOCK.store(true, Ordering::Relaxed);
    let content = store(&mut session, "second", &second_chunks()).unwrap();
    session.commit(content, &CancelToken::default()).unwrap();
    eprintln!("{DONE}");
    wait_for_parent();
}

fn start_writer(root: &Path) -> Child {
    Child::start("killed_writer_frees_the_lock", root)
}

/// The number of calls of a writer that is not killed before its end.
fn count_calls(scenario: &Scenario) -> u64 {
    let dir = scenario.copy();
    let writer = start_writer(dir.path());
    let calls = (0..).find(|_| writer.line() == DONE).unwrap();
    writer.kill();
    assert!(scenario.check(dir.path(), "not interrupted").is_some());
    calls
}

/// Starts sessions until one gets the lock.
fn expect_free_in_time(repository: &Repository, case: &str) {
    let start = Instant::now();
    loop {
        match repository.start_session(&OPTIONS) {
            Ok(_) => break,
            Err(Error::Locked) if start.elapsed() < FREE_LIMIT => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("{case}: {error:?} after {:?}", start.elapsed()),
        }
    }
    assert!(start.elapsed() < FREE_LIMIT, "{case}");
}

fn seed() -> u64 {
    match env::var(SEED) {
        Ok(seed) => seed.parse().unwrap(),
        // `noise` uses the lower half of a seed.
        Err(_) => getrandom::u32().unwrap().into(),
    }
}

#[test]
fn killed_writer_frees_the_lock() {
    run_as_child(write_until_killed);
    let seed = seed();
    println!("{SEED}={seed}");
    let random = noise(seed, KILLS * 16);
    let mut words = random.as_chunks::<8>().0.iter();
    let mut next = |end| u64::from_le_bytes(*words.next().unwrap()) % end;
    let scenario = Scenario::new();
    let calls = count_calls(&scenario);

    for kill in 0..KILLS {
        let call = next(calls);
        let delay = Duration::from_micros(next(MAX_DELAY_US));
        let moment = format!("seed {seed}, kill {kill}: {delay:?} after call {call} of {calls}");
        let new_directory = || scenario.copy();
        on_each_path(new_directory, |place, root| {
            let case = format!("{place}, {moment}");
            let writer = start_writer(root);
            (0..=call).for_each(|_| assert_ne!(writer.line(), DONE, "{case}"));
            thread::sleep(delay);
            writer.kill();

            let repository = Repository::open(root).unwrap();
            expect_free_in_time(&repository, &case);
            scenario.check(root, &case);
            scenario.check_new_session(&repository, root, &case);
        });
    }
}

/// Shows that the helper closes the file of a lock, and that its holder notices.
#[cfg(windows)]
#[test]
fn lock_file_closed_by_the_server_is_of_no_use() {
    use skugga_repo::storage::{LocalStorage, LockMode, LockName, Storage};

    let dir = tempfile::tempdir().unwrap();
    let share = share::Share::new(dir.path());
    let storage = LocalStorage::new(share.path());
    let lock = storage.lock(LockName::Writer, LockMode::Exclusive);
    let mut lock = lock.unwrap().unwrap();
    lock.confirm().unwrap();

    share.close_file(r"locks\writer");

    assert!(lock.confirm().is_err());
}
