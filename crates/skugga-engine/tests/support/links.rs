//! Links as both systems make them, and the junctions of Windows.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;

/// A symbolic link. Windows tells links to directories from links to files, so this one is of
/// the kind of what `destination` is when the link is made.
pub fn symlink(destination: impl AsRef<Path>, link: impl AsRef<Path>) -> io::Result<()> {
    let (destination, link) = (destination.as_ref(), link.as_ref());
    #[cfg(unix)]
    return std::os::unix::fs::symlink(destination, link);
    #[cfg(windows)]
    {
        use std::os::windows::fs::{symlink_dir, symlink_file};
        let beside = link.parent().unwrap_or_else(|| Path::new(""));
        match beside.join(destination).is_dir() {
            true => symlink_dir(destination, link),
            false => symlink_file(destination, link),
        }
    }
}

/// Removes a link, not what it leads to.
pub fn remove_link(link: &Path) {
    // Windows removes a link to a directory, and a junction, as a directory.
    #[cfg(windows)]
    if fs::remove_dir(link).is_ok() {
        return;
    }
    fs::remove_file(link).unwrap();
}

/// A junction on Windows, which needs no right to make links. Returns it; elsewhere there are
/// none.
pub fn junction(destination: &Path, link: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let mut command = Command::new("cmd");
        command.args(["/c", "mklink", "/J"]).arg(link);
        let output = command.arg(destination).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        Some(link.to_owned())
    }
    #[cfg(unix)]
    {
        let _ = (destination, link);
        None
    }
}
