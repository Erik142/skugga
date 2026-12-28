//! Links that a test puts into a repository: symbolic links, and junctions on Windows.

use std::fs;
use std::path::{Path, PathBuf};

/// Puts a symbolic link to `target` at `link`. Windows asks for the kind, which is that of an
/// absent target if it is no directory.
pub fn symlink(target: &Path, link: &Path) {
    let (target, link) = (native(target), native(link));
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link).unwrap();
    } else {
        std::os::windows::fs::symlink_file(target, link).unwrap();
    }
}

/// Puts a junction to the directory `target` at `link`. `std` cannot make one.
#[cfg(windows)]
pub fn junction(target: &Path, link: &Path) {
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([native(link), native(target)])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// Removes a link to a directory, and not what it leads to.
pub fn remove_directory_link(link: &Path) {
    #[cfg(unix)]
    fs::remove_file(link).unwrap();
    #[cfg(windows)]
    fs::remove_dir(link).unwrap();
}

/// Windows does not follow a link to a path with `/`, and `mklink` takes it for an option.
fn native(path: &Path) -> PathBuf {
    path.components().collect()
}
