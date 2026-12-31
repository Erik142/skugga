//! Where the ledger is, and when it is trusted (write-guard BR-04, BR-05).

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

#[cfg(windows)]
use skugga_os::link_count;

use super::{Entry, FOLDERS, NAME, parse};

/// The entries of the ledger of this computer. There are none if it is missing, damaged or
/// linked, or if anybody except administrators can change it or one of its folders.
#[cfg(windows)]
pub fn read() -> Vec<Entry> {
    let base = skugga_os::program_data();
    let entries = base.and_then(|base| read_below(&base, only_administrators));
    // A ledger that cannot be examined allows nothing.
    entries.unwrap_or_default()
}

/// Whether this is a file or folder, not a link, that only administrators can change.
#[cfg(windows)]
pub fn is_protected(path: &Path) -> io::Result<bool> {
    let file = open(path)?;
    Ok(!file.metadata()?.is_symlink() && only_administrators(&file)?)
}

#[cfg(windows)]
fn only_administrators(file: &File) -> io::Result<bool> {
    let rights = skugga_os::rights(file)?;
    Ok(super::rights::only_administrators(&rights))
}

/// `trusted` tells of an open file or folder whether only administrators can change it. What it
/// is asked about is what is read afterwards.
fn read_below(base: &Path, trusted: impl Fn(&File) -> io::Result<bool>) -> io::Result<Vec<Entry>> {
    let mut place = base.to_owned();
    // From the outside, because whoever can change a folder decides what is in it.
    for name in FOLDERS {
        place.push(name);
        let folder = open(&place)?;
        if !folder.metadata()?.is_dir() || !trusted(&folder)? {
            return Ok(Vec::new());
        }
    }
    let mut ledger = open(&place.join(NAME))?;
    let is_alone = ledger.metadata()?.is_file() && link_count(&ledger)? == 1;
    if !is_alone || !trusted(&ledger)? {
        return Ok(Vec::new());
    }
    let mut content = Vec::new();
    ledger.read_to_end(&mut content)?;
    Ok(parse(&content))
}

/// Opens a file or folder to read it. A link is opened itself, and is neither of the two.
#[cfg(windows)]
fn open(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(super::OPEN_ITSELF)
        .open(path)
}

/// Fails for a link, which `std` cannot open itself.
#[cfg(unix)]
fn open(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::MetadataExt;

    let file = File::open(path)?;
    let (opened, named) = (file.metadata()?, std::fs::symlink_metadata(path)?);
    if (opened.dev(), opened.ino()) == (named.dev(), named.ino()) {
        Ok(file)
    } else {
        Err(io::Error::other("a link"))
    }
}

#[cfg(unix)]
fn link_count(file: &File) -> io::Result<u64> {
    Ok(std::os::unix::fs::MetadataExt::nlink(&file.metadata()?))
}

#[cfg(test)]
mod tests;
