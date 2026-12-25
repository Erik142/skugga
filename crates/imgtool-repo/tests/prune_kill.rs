//! A pruning process that is killed (repository-maintenance FR-21).

mod common;

use std::env;
use std::io;
use std::path::Path;
use std::thread;
use std::time::Duration;

use imgtool_repo::storage::ObjectKind;

use common::child::{Child, run_as_child};
use common::everything::Everything;
use common::fixture::{names, noise};
use common::hooked::open_hooked;
use common::pruned::prune;

const TEST: &str = "killed_prune_keeps_backups";
const KILLS: usize = 50;
/// More than most calls of the storage take.
const MAX_DELAY_US: u64 = 6000;
const DONE: &str = "done";
/// Repeats the choices of an earlier run. The exact moments still depend on the machine.
const SEED: &str = "IMGTOOL_TEST_SEED";

/// The child: prunes, and writes a line to stderr before each call of the storage and at the end.
/// Then it waits to be killed, or for the parent to die.
fn prune_until_killed(root: &Path) {
    let repository = open_hooked(root, |call| eprintln!("{call}"));
    prune(&repository).unwrap();
    eprintln!("{DONE}");
    io::stdin().read_line(&mut String::new()).unwrap();
}

fn seed() -> u64 {
    match env::var(SEED) {
        Ok(seed) => seed.parse().unwrap(),
        // `noise` uses the lower half of a seed.
        Err(_) => getrandom::u32().unwrap().into(),
    }
}

/// The number of calls of a prune that is not killed before its end.
fn count_calls(scenario: &Everything) -> u64 {
    let dir = scenario.copy();
    let child = Child::start(TEST, dir.path());
    let calls = (0..).find(|_| child.line() == DONE).unwrap();
    child.kill();
    scenario.check(dir.path(), "not interrupted");
    calls
}

#[test]
fn killed_prune_keeps_backups() {
    run_as_child(prune_until_killed);
    let seed = seed();
    println!("{SEED}={seed}");
    let random = noise(seed, KILLS * 16);
    let mut words = random.as_chunks::<8>().0.iter();
    let mut next = |end| u64::from_le_bytes(*words.next().unwrap()) % end;
    let scenario = Everything::new();
    let calls = count_calls(&scenario);

    let mut unfinished_files = 0;
    for kill in 0..KILLS {
        let call = next(calls);
        let delay = Duration::from_micros(next(MAX_DELAY_US));
        let case = format!("seed {seed}, kill {kill}: {delay:?} after call {call} of {calls}");
        let dir = scenario.copy();
        let child = Child::start(TEST, dir.path());
        (0..=call).for_each(|call| assert_eq!(child.line(), call.to_string(), "{case}"));
        thread::sleep(delay);
        child.kill();

        scenario.check(dir.path(), &case);
        unfinished_files += names(dir.path(), ObjectKind::Tmp).len();
        scenario.check_repeated(dir.path(), &case);
    }
    println!("{KILLS} kills left {unfinished_files} unfinished files");
}
