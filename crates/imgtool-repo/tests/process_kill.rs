//! A writing process that is killed leaves earlier backups intact (FR-11).

mod common;

use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use std::{env, thread};

use imgtool_format::blob::BlobType;
use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;

use common::fixture::{noise, store};
use common::scenario::{NEW_CHUNKS, OPTIONS, Scenario, second_chunks};

const KILLS: usize = 50;
/// The child reports this many steps before the last one, which is the commit.
const PUTS: usize = NEW_CHUNKS + 1;
/// Tells the child process which repository to write to.
const CHILD_REPOSITORY: &str = "IMGTOOL_TEST_CHILD_REPOSITORY";
/// Repeats the choices of an earlier run. The exact moments still depend on the machine.
const SEED: &str = "IMGTOOL_TEST_SEED";
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);

/// The child: makes the second backup, and writes a line to stderr before each chunk, before
/// the commit and after it. Then it waits to be killed, or for the parent to die.
fn write_until_killed(root: &Path) {
    let cancel = CancelToken::default();
    let repository = Repository::open(root).unwrap();
    let chunks = second_chunks();
    assert_eq!(chunks.len(), PUTS);
    let mut session = repository.start_session(&OPTIONS).unwrap();
    for (step, chunk) in chunks.iter().enumerate() {
        eprintln!("{step}");
        session.put(BlobType::Data, chunk, &cancel).unwrap();
    }
    // Adds only the map, because the chunks are already there.
    let content = store(&mut session, "second", &chunks).unwrap();
    eprintln!("{PUTS}");
    session.commit(content, &cancel).unwrap();
    eprintln!("{}", PUTS + 1);
    io::stdin().read_line(&mut String::new()).unwrap();
}

/// This test binary, running the test as another process. It is killed when dropped.
struct Writer {
    child: Child,
    lines: Receiver<String>,
}

impl Writer {
    fn start(repository: &Path) -> Self {
        let test = "killed_process_keeps_earlier_backups";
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

impl Drop for Writer {
    fn drop(&mut self) {
        // Fails if the child has already ended.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How long each step of a child takes that is not killed before the end.
fn step_durations(scenario: &Scenario) -> Vec<Duration> {
    let dir = scenario.copy();
    let writer = Writer::start(dir.path());
    writer.wait_for(0);
    let mut start = Instant::now();
    let durations = (1..=PUTS + 1).map(|step| {
        writer.wait_for(step);
        let end = Instant::now();
        end - std::mem::replace(&mut start, end)
    });
    let durations = durations.collect();
    writer.kill();
    assert!(scenario.check(dir.path(), "not interrupted").is_some());
    durations
}

/// A step and the delay after its start. The commit takes a quarter of the kills, because most
/// of the protocol is there.
fn moment(random: [u64; 3], durations: &[Duration]) -> (usize, Duration) {
    let [which, step, delay] = random;
    let step = match which % 4 {
        0 => PUTS,
        _ => (step % PUTS as u64) as usize,
    };
    let fraction = (delay % 1000) as f64 / 1000.0;
    (step, durations[step].mul_f64(fraction))
}

fn seed() -> u64 {
    match env::var(SEED) {
        Ok(seed) => seed.parse().unwrap(),
        // The fixture uses the lower half of a seed.
        Err(_) => getrandom::u32().unwrap().into(),
    }
}

#[test]
fn killed_process_keeps_earlier_backups() {
    if let Some(root) = env::var_os(CHILD_REPOSITORY) {
        return write_until_killed(Path::new(&root));
    }
    let seed = seed();
    println!("{SEED}={seed}");
    let random = noise(seed, KILLS * 24);
    let mut words = random.as_chunks::<8>().0.iter();
    let mut next = || u64::from_le_bytes(*words.next().unwrap());
    let scenario = Scenario::new();
    let durations = step_durations(&scenario);

    let mut before_commit = 0;
    for kill in 0..KILLS {
        let (step, delay) = moment([next(), next(), next()], &durations);
        let case = format!("seed {seed}, kill {kill}: {delay:?} after step {step}");
        let dir = scenario.copy();
        let writer = Writer::start(dir.path());
        (0..=step).for_each(|step| writer.wait_for(step));
        thread::sleep(delay);
        writer.kill();

        let second = scenario.check(dir.path(), &case);

        before_commit += usize::from(second.is_none());
        let repository = Repository::open(dir.path()).unwrap();
        scenario.check_new_session(&repository, dir.path(), &case);
    }
    println!("{before_commit} of {KILLS} kills were before the commit");
    assert!(before_commit >= KILLS / 2, "only {before_commit}");
}
