//! Another process that holds a file open or locked.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use std::{env, thread};

use crate::programs;
use crate::report::error_code;
use crate::win::FILE_FLAG_OPEN_REPARSE_POINT;

pub const LOCK: &str = "lock";
pub const LOCK_SHARED: &str = "lock-shared";

/// Opens a lock file as `take_lock` in `skugga-repo` does.
pub fn open_lock_file(path: &Path, writable: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    if writable {
        options.write(true).create(true).truncate(false);
    }
    options.open(path)
}

/// Opens and locks without waiting. The text is `taken`, `blocked` or an error code.
pub fn try_lock(path: &Path, kind: &str) -> (Option<File>, String) {
    let file = match open_lock_file(path, kind == LOCK) {
        Ok(file) => file,
        Err(error) => return (None, format!("open:{}", error_code(&error))),
    };
    let result = match kind {
        LOCK => file.try_lock(),
        _ => file.try_lock_shared(),
    };
    match result {
        Ok(()) => (Some(file), "taken".to_owned()),
        Err(TryLockError::WouldBlock) => (None, "blocked".to_owned()),
        Err(TryLockError::Error(error)) => (None, format!("lock:{}", error_code(&error))),
    }
}

/// The other process: says what it got, and keeps it until its input ends.
/// `kind` is a lock, or the share mode to open the file with.
pub fn hold(kind: &str, path: &Path) -> bool {
    let (_file, answer) = match kind.parse() {
        Ok(share_mode) => {
            let file = OpenOptions::new()
                .read(true)
                .share_mode(share_mode)
                .open(path);
            match file {
                Ok(file) => (Some(file), "opened".to_owned()),
                Err(error) => (None, error_code(&error)),
            }
        }
        Err(_) => try_lock(path, kind),
    };
    println!("{answer}");
    io::stdin().read_to_end(&mut Vec::new()).is_ok()
}

/// Ends the other process when dropped.
pub struct Holder {
    child: Child,
    input: Option<ChildStdin>,
}

impl Holder {
    /// Returns it with what the other process got: `opened`, `taken`, `blocked` or an error code.
    pub fn start(kind: &str, path: &Path) -> Result<(Self, String), String> {
        let program = env::current_exe().map_err(|error| error.to_string())?;
        let mut child = Command::new(program)
            .args(["hold", kind])
            .arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("holder does not start: {error}"))?;
        let output = BufReader::new(child.stdout.take().expect("piped"));
        let input = child.stdin.take();
        let holder = Self { child, input };
        let (sender, line) = mpsc::channel();
        thread::spawn(move || output.lines().next().map(|line| sender.send(line)));
        match line.recv_timeout(Duration::from_secs(60)) {
            Ok(Ok(answer)) => Ok((holder, answer)),
            _ => Err("holder does not answer".to_owned()),
        }
    }

    /// As [`start`](Self::start), but anything other than `expected` is an error.
    pub fn expect(kind: &str, path: &Path, expected: &str) -> Result<Self, String> {
        match Self::start(kind, path)? {
            (holder, answer) if answer == expected => Ok(holder),
            (_, answer) => Err(format!("holder {kind} of {}: {answer}", path.display())),
        }
    }

    /// Ends the process with `TerminateProcess`.
    pub fn kill(mut self) {
        let _ = self.child.kill();
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        drop(self.input.take());
        programs::wait(&mut self.child, Duration::from_secs(10));
    }
}
