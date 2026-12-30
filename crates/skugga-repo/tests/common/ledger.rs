//! The list of the disk images that the harness made on this computer. An image is written down
//! before it is attached, so that the images of a killed run are found again.

use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use skugga_guard::ledger::{Entry, parse, render};

/// The name of the ledger in the directory of the harness.
pub const NAME: &str = "ledger.txt";

/// The right to change the ledger. Only one exists on the computer at any time.
pub struct Ledger {
    directory: PathBuf,
    /// Windows and Unix release it when the process ends, also if it is killed.
    _lock: File,
}

impl Ledger {
    /// Waits for whoever has the ledger, but not longer than `limit`.
    pub fn open(directory: &Path, limit: Duration) -> io::Result<Self> {
        let mut options = File::options();
        // Not truncated, which Windows may refuse while another process has the lock.
        options.write(true).create(true).truncate(false);
        let lock = options.open(directory.join("lock"))?;
        wait_for(&lock, limit)?;
        Ok(Self {
            directory: directory.to_owned(),
            _lock: lock,
        })
    }

    pub fn add(&mut self, entry: Entry) -> io::Result<()> {
        let mut entries = read(&self.directory)?;
        entries.push(entry);
        self.replace(&entries)
    }

    pub fn remove(&mut self, path: &Path) -> io::Result<()> {
        let mut entries = read(&self.directory)?;
        entries.retain(|entry| entry.path != path);
        self.replace(&entries)
    }

    /// Never leaves a half-written ledger, and replaces a link instead of following it.
    fn replace(&mut self, entries: &[Entry]) -> io::Result<()> {
        let new = self.directory.join("ledger.new");
        fs::write(&new, render(entries))?;
        fs::rename(&new, self.directory.join(NAME))
    }
}

fn wait_for(lock: &File, limit: Duration) -> io::Result<()> {
    let started = Instant::now();
    while let Err(error) = lock.try_lock() {
        if matches!(error, TryLockError::Error(_)) || started.elapsed() >= limit {
            return Err(error.into());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Returns the entries of the ledger in the directory of the harness. One that is missing,
/// damaged or a link counts as empty (write-guard BR-04).
pub fn read(directory: &Path) -> io::Result<Vec<Entry>> {
    let path = directory.join(NAME);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(Vec::new()),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    }
    Ok(parse(&fs::read(path)?))
}
