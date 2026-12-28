//! Where the questions work, the shares they use, and how all of it is removed.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

use crate::programs::net;
use crate::{report, vhdx};

pub const SHARES: [&str; 2] = ["skuggaspike1", "skuggaspike2"];

/// In the profile, where the user has full access by name. Holds nothing but files of the spike.
pub fn root() -> PathBuf {
    let profile = env::var_os("USERPROFILE").expect("USERPROFILE is set");
    Path::new(&profile).join("skugga-spike")
}

pub fn unc(share: &str) -> PathBuf {
    PathBuf::from(format!(r"\\localhost\{share}"))
}

/// Shares a directory and returns its UNC path, once it can be used.
pub fn share(name: &str, directory: &Path) -> Result<PathBuf, String> {
    let variable = |name| env::var(name).map_err(|error| format!("{name}: {error}"));
    let what = format!("{name}={}", directory.display());
    let user = (variable("COMPUTERNAME")?, variable("USERNAME")?);
    let grant = format!(r"/GRANT:{}\{},FULL", user.0, user.1);
    net(&["share", &what, &grant])?;
    let path = unc(name);
    let started = Instant::now();
    loop {
        match fs::read_dir(&path) {
            Ok(_) => return Ok(path),
            Err(error) if started.elapsed() > Duration::from_secs(15) => {
                return report::say("the new share", Err(error));
            }
            Err(_) => thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// Also closes what is open on it.
pub fn unshare(name: &str) -> Result<String, String> {
    net(&["share", name, "/delete", "/y"])
}

/// Removes shares, disk images and files of all questions, and returns what did not work.
pub fn cleanup() -> Vec<String> {
    let mut problems = Vec::new();
    for name in SHARES {
        if net(&["share", name]).is_ok() {
            problems.extend(unshare(name).err());
        }
    }
    let root = root();
    let directories = fs::read_dir(&root).into_iter().flatten().flatten();
    for directory in directories {
        problems.extend(vhdx::remove_all(&directory.path()));
    }
    problems.extend(remove(&root).err());
    problems
}

/// Does not follow links, junctions or mount points. The server may need a moment to close files.
fn remove(root: &Path) -> Result<(), String> {
    let started = Instant::now();
    loop {
        match fs::remove_dir_all(root) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound && !root.exists() => {
                return Ok(());
            }
            Err(error) if started.elapsed() > Duration::from_secs(15) => {
                return report::say("removing the work directory", Err(error));
            }
            Err(_) => thread::sleep(Duration::from_millis(500)),
        }
    }
}
