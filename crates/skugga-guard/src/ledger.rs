//! The list of the disk images that the test harness made on this computer.

use std::fmt::Write;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

#[cfg(any(windows, test))]
mod place;
#[cfg(any(windows, test))]
mod rights;

#[cfg(windows)]
pub use place::{is_protected, read};

/// Where the ledger is: one folder in the other, below the folder of Windows for the data of all
/// users (`%ProgramData%`). The first one also has the [marker](crate::MARKER).
pub const FOLDERS: [&str; 2] = ["skugga", "test-vhdx"];
pub const NAME: &str = "ledger.txt";

const HEADER: &str = "skugga vhdx ledger 1";
/// The last line, so that a ledger that was cut off is recognised.
const FOOTER: &str = "end";

/// Which file something is, whatever its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileIdentity {
    pub(crate) volume: u64,
    pub(crate) file: u128,
}

impl FileIdentity {
    /// Returns `None` if nothing has this path. Does not follow a link.
    pub fn of(path: &Path) -> io::Result<Option<Self>> {
        match identity(path) {
            Ok(identity) => Ok(Some(identity)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Opens a link itself instead of what it leads to, and also folders:
/// `FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS`.
#[cfg(windows)]
const OPEN_ITSELF: u32 = 0x0020_0000 | 0x0200_0000;

/// Asks for no access, because Windows would refuse any for an attached image.
#[cfg(windows)]
fn identity(path: &Path) -> io::Result<FileIdentity> {
    use std::os::windows::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(OPEN_ITSELF)
        .open(path)?;
    let id = skugga_os::file_id(&file)?;
    Ok(FileIdentity {
        volume: id.volume_serial,
        file: u128::from_le_bytes(id.file_id),
    })
}

#[cfg(unix)]
fn identity(path: &Path) -> io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;

    let metadata = std::fs::symlink_metadata(path)?;
    Ok(FileIdentity {
        volume: metadata.dev(),
        file: metadata.ino().into(),
    })
}

/// A disk image. The path alone is not enough, because a file can be replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub identity: FileIdentity,
}

/// The content of a ledger with these entries.
pub fn render(entries: &[Entry]) -> String {
    let mut text = format!("{HEADER}\n");
    for Entry { path, identity } in entries {
        let FileIdentity { volume, file } = identity;
        writeln!(text, "{volume:016x} {file:032x} {}", path.display()).expect("text has no limit");
    }
    text + FOOTER + "\n"
}

/// Returns the entries of a ledger. A damaged one counts as empty.
pub fn parse(content: &[u8]) -> Vec<Entry> {
    let Ok(text) = str::from_utf8(content) else {
        return Vec::new();
    };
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
    let identity = FileIdentity { volume, file };
    Some(Entry { path, identity })
}

#[cfg(test)]
mod tests;
