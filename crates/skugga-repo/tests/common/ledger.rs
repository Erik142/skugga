//! The list of the disk images that the harness made on this computer. An image is written down
//! before it is attached, so that the images of a killed run are found again.

use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use skugga_guard::ledger::{Entry, NAME, parse, render};

/// How the harness makes what others must not change.
#[derive(Clone, Copy)]
pub struct Making {
    /// Also succeeds if the folder exists, whatever its rights are.
    pub folder: fn(&Path) -> io::Result<()>,
    /// Fails if the file exists.
    pub file: fn(&Path) -> io::Result<File>,
    /// Whether the rights of a folder are as if it was made here.
    pub is_protected: fn(&Path) -> io::Result<bool>,
}

/// With the rights that the folder above passes on. Only for tests of the harness itself.
pub const PLAIN: Making = Making {
    folder: |path| fs::create_dir_all(path),
    file: |path| File::create_new(path),
    is_protected: |_| Ok(true),
};

/// For administrators only, so that the guard trusts it (write-guard BR-04).
#[cfg(windows)]
pub const FOR_ADMINISTRATORS: Making = Making {
    folder: |path| match skugga_os::create_admin_folder(path) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result,
    },
    file: skugga_os::create_admin_file,
    is_protected: skugga_guard::ledger::is_protected,
};

/// The right to change the ledger. Only one exists on the computer at any time.
pub struct Ledger {
    directory: PathBuf,
    making: Making,
    /// Windows and Unix release it when the process ends, also if it is killed.
    _lock: File,
}

impl Ledger {
    /// Waits for whoever has the ledger, but not longer than `limit`.
    pub fn open(directory: &Path, making: Making, limit: Duration) -> io::Result<Self> {
        let lock = open_lock(&directory.join("lock"))?;
        wait_for(&lock, limit)?;
        Ok(Self {
            directory: directory.to_owned(),
            making,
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
        // Left by a run that was killed.
        match fs::remove_file(&new) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        // Closed before it is renamed.
        (self.making.file)(&new)?.write_all(render(entries).as_bytes())?;
        fs::rename(&new, self.directory.join(NAME))
    }
}

/// Makes the file if there is none. Refuses a link, and changes nothing behind it.
fn open_lock(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    // Not truncated, which Windows may refuse while another process has the lock.
    options.write(true).create(true).truncate(false);
    #[cfg(windows)]
    {
        /// Opens a link itself.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        std::os::windows::fs::OpenOptionsExt::custom_flags(
            &mut options,
            FILE_FLAG_OPEN_REPARSE_POINT,
        );
    }
    // `std` cannot open a link itself on other systems, where only tests of the harness run.
    if !cfg!(windows) && path.is_symlink() {
        return Err(io::Error::other("the lock is a link"));
    }
    let lock = options.open(path)?;
    if !lock.metadata()?.is_file() {
        return Err(io::Error::other("the lock is no file"));
    }
    Ok(lock)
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
