//! This test binary, running one of its tests as another process.

use std::env;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

/// Tells the child process which repository to use.
const CHILD_REPOSITORY: &str = "SKUGGA_TEST_CHILD_REPOSITORY";
const TIMEOUT: Duration = Duration::from_secs(60);

/// Calls `run` with the repository and does not return, if this process is a child.
pub fn run_as_child(run: impl FnOnce(&Path)) {
    if let Some(root) = env::var_os(CHILD_REPOSITORY) {
        run(Path::new(&root));
        std::process::exit(0);
    }
}

/// Killed when dropped. A child that waits for a line of input also ends when its parent does.
pub struct Child {
    child: std::process::Child,
    pub input: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Child {
    /// `test` must start with [`run_as_child`].
    pub fn start(test: &str, repository: &Path) -> Self {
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
        let input = child.stdin.take();
        Self {
            child,
            input,
            lines,
        }
    }

    /// The next line that the child writes to stderr.
    pub fn line(&self) -> String {
        self.lines.recv_timeout(TIMEOUT).unwrap()
    }

    /// Lets the child go on, and waits until it has ended with success.
    pub fn finish(mut self) {
        drop(self.input.take());
        let status = self.child.wait().unwrap();
        let lines: Vec<_> = self.lines.try_iter().collect();
        assert!(status.success(), "{status}: {lines:?}");
    }

    /// Kills the child, which must still be running, and waits until it is gone. Returns the lines
    /// that it wrote to stderr and nobody has read.
    pub fn kill(mut self) -> Vec<String> {
        assert_eq!(self.child.try_wait().unwrap(), None, "the child has ended");
        self.child.kill().unwrap();
        let status = self.child.wait().unwrap();
        assert!(!status.success(), "{status}");
        self.lines.iter().collect()
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        // Fails if the child has already ended.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
