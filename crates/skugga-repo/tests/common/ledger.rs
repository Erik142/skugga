//! The list of the disk images that the harness made on this computer. An image is written down
//! before it is attached, so that the images of a killed run are found again.

use std::fmt::Write;
use std::fs::{self, File, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

/// The name of the ledger in the directory of the harness.
pub const NAME: &str = "ledger.txt";
const HEADER: &str = "skugga vhdx ledger 1";
/// The last line, so that a ledger that was cut off is recognised.
const FOOTER: &str = "end";

/// Which file something is, whatever its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    volume: u64,
    file: u128,
}

impl Identity {
    /// Returns `None` if nothing has this path. Does not follow a link.
    pub fn of(path: &Path) -> io::Result<Option<Self>> {
        match identity(path) {
            Ok(identity) => Ok(Some(identity)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Asks for no access, because Windows would refuse any for an attached image.
#[cfg(windows)]
fn identity(path: &Path) -> io::Result<Identity> {
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let id = skugga_os::file_id(&file)?;
    Ok(Identity {
        volume: id.volume_serial,
        file: u128::from_le_bytes(id.file_id),
    })
}

#[cfg(unix)]
fn identity(path: &Path) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt;

    let metadata = fs::symlink_metadata(path)?;
    Ok(Identity {
        volume: metadata.dev(),
        file: metadata.ino().into(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub identity: Identity,
}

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
    Ok(parse(&String::from_utf8_lossy(&fs::read(path)?)))
}

fn render(entries: &[Entry]) -> String {
    let mut text = format!("{HEADER}\n");
    for Entry { path, identity } in entries {
        let Identity { volume, file } = identity;
        writeln!(text, "{volume:016x} {file:032x} {}", path.display()).expect("text has no limit");
    }
    text + FOOTER + "\n"
}

fn parse(text: &str) -> Vec<Entry> {
    let entries: Vec<Entry> = text.lines().filter_map(parse_line).collect();
    // Finds every damage, because each ledger can be written in one way only.
    if render(&entries) == text {
        entries
    } else {
        Vec::new()
    }
}

fn parse_line(line: &str) -> Option<Entry> {
    let mut fields = line.splitn(3, ' ');
    let volume = u64::from_str_radix(fields.next()?, 16).ok()?;
    let file = u128::from_str_radix(fields.next()?, 16).ok()?;
    let path = PathBuf::from(fields.next()?);
    let identity = Identity { volume, file };
    Some(Entry { path, identity })
}
