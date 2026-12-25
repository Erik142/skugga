//! A restoring process that is killed never leaves a target that looks complete (image-restore
//! FR-15, FR-16).
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/hooked.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod hooked;
#[path = "support/images.rs"]
mod images;
#[path = "support/overwritten.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod overwritten;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;
#[path = "support/tables.rs"]
mod tables;

use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use std::{env, thread};

use hooked::HookedTarget;
use images::noise;
use imgtool_engine::target_file::{Existing, TargetFile};
use imgtool_format::header::ObjectId;
use imgtool_repo::Repository;
use overwritten::{Overwritten, State};
use stored_backup::restore_run::restore_quietly;

const KILLS: usize = 20;
/// Operations on the target of an [`Overwritten`].
const OPERATIONS: usize = 10;
/// The child waits this long before each operation, so that a kill can hit it there.
const PAUSE: Duration = Duration::from_millis(5);
/// A bit more than an operation takes together with the pause.
const MAX_DELAY_US: u64 = 8000;
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);
/// Tell the child process what to restore, and to where.
const CHILD_REPOSITORY: &str = "IMGTOOL_TEST_CHILD_REPOSITORY";
const CHILD_BACKUP: &str = "IMGTOOL_TEST_CHILD_BACKUP";
const CHILD_TARGET: &str = "IMGTOOL_TEST_CHILD_TARGET";
/// Repeats the choices of an earlier run. The exact moments still depend on the machine.
const SEED: &str = "IMGTOOL_TEST_SEED";

/// The child: restores, and writes a line to stderr before each operation on the target and after
/// the last one. Then it waits to be killed, or for the parent to die.
fn restore_until_killed(root: &Path) {
    let repository = Repository::open(root).unwrap();
    let backup = ObjectId::from_hex(&env::var(CHILD_BACKUP).unwrap()).unwrap();
    let path = env::var_os(CHILD_TARGET).unwrap();
    let target = TargetFile::open(Path::new(&path), root, Existing::Overwrite).unwrap();
    let mut target = HookedTarget::new(target, |operations| {
        eprintln!("{operations}");
        thread::sleep(PAUSE);
    });
    restore_quietly(&repository, &backup, &mut target).unwrap();
    assert_eq!(target.operations, OPERATIONS);
    eprintln!("{OPERATIONS}");
    io::stdin().read_line(&mut String::new()).unwrap();
}

/// This test binary, running the test as another process. It is killed when dropped.
struct Restorer {
    child: Child,
    lines: Receiver<String>,
}

impl Restorer {
    fn start(scenario: &Overwritten) -> Self {
        let test = "killed_restore_can_be_repeated";
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD_REPOSITORY, scenario.backup.root.path())
            .env(CHILD_BACKUP, scenario.backup.id.to_string())
            .env(CHILD_TARGET, &scenario.path)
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
        Self { child, lines }
    }

    fn wait_for(&self, step: usize) {
        let line = self.lines.recv_timeout(CHILD_TIMEOUT);
        assert_eq!(line, Ok(step.to_string()));
    }

    /// Kills the child, which must still be running, and waits until it is gone.
    fn kill(mut self) {
        assert_eq!(self.child.try_wait().unwrap(), None, "the child has ended");
        self.child.kill().unwrap();
        let status = self.child.wait().unwrap();
        assert!(!status.success(), "{status}");
    }
}

impl Drop for Restorer {
    fn drop(&mut self) {
        // Fails if the child has already ended.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn seed() -> u64 {
    match env::var(SEED) {
        Ok(seed) => seed.parse().unwrap(),
        // `noise` uses the lower half of a seed.
        Err(_) => RandomState::new().hash_one(0) >> 32,
    }
}

#[test]
fn killed_restore_can_be_repeated() {
    if let Some(root) = env::var_os(CHILD_REPOSITORY) {
        return restore_until_killed(Path::new(&root));
    }
    let seed = seed();
    println!("{SEED}={seed}");
    let random = noise(seed, KILLS * 16);
    let mut words = random.as_chunks::<8>().0.iter();
    let mut next = |end| u64::from_le_bytes(*words.next().unwrap()) % end;
    let scenario = Overwritten::new();

    let mut incomplete = 0;
    for kill in 0..KILLS {
        // After the last step, the restore has ended.
        let step = next(OPERATIONS as u64 + 1) as usize;
        let delay = Duration::from_micros(next(MAX_DELAY_US));
        let case = format!("seed {seed}, kill {kill}: {delay:?} after step {step}");
        scenario.reset();
        let restorer = Restorer::start(&scenario);
        (0..=step).for_each(|step| restorer.wait_for(step));
        thread::sleep(delay);
        restorer.kill();

        // Fails if the target looks complete, but is not.
        let state = scenario.state(&case);

        if step == OPERATIONS {
            assert_eq!(state, State::Complete, "{case}");
        }
        incomplete += usize::from(state == State::Incomplete);
        scenario.repeat(&case);
    }
    println!("{incomplete} of {KILLS} kills left an incomplete target");
    assert!(incomplete > 0);
}
