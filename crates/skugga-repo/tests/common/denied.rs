//! Takes rights on a part of a repository away until dropped, with modes on Unix. On Windows,
//! access control lists stop only the opening of files: the privileges of a hosted runner let it
//! list, create and delete in spite of them. No privilege overrides how a file that is open may
//! be shared, so open handles stand in for those.

use std::path::{Path, PathBuf};

/// Gives the rights back when dropped, so that the directory can be deleted.
pub struct Denied {
    path: PathBuf,
    #[cfg(unix)]
    modes: Vec<(PathBuf, std::fs::Permissions)>,
    /// Open handles. Nothing was denied in an access control list if there are any.
    #[cfg(windows)]
    held: Vec<std::fs::File>,
}

impl Denied {
    /// Nobody may read this file, or list this directory.
    pub fn reading(path: &Path) -> Self {
        #[cfg(unix)]
        return Self::set_modes(path, vec![(path.to_owned(), 0o000)]);
        #[cfg(windows)]
        if path.is_dir() {
            Self::hold(path, &[path.to_owned()], 0)
        } else {
            Self::deny(path, "(RD)")
        }
    }

    /// No file in this directory can be deleted or renamed. On Unix, nothing can be created
    /// there either.
    pub fn deleting(directory: &Path) -> Self {
        #[cfg(unix)]
        return Self::set_modes(directory, vec![(directory.to_owned(), 0o500)]);
        #[cfg(windows)]
        {
            /// `FILE_SHARE_READ | FILE_SHARE_WRITE`, but not `FILE_SHARE_DELETE`.
            const NOT_FOR_DELETION: u32 = 3;
            let entries = std::fs::read_dir(directory).unwrap();
            let paths = entries.map(|entry| entry.unwrap().path());
            let files: Vec<_> = paths.filter(|path| path.is_file()).collect();
            Self::hold(directory, &files, NOT_FOR_DELETION)
        }
    }

    /// No file below `root` can be written or created. On Unix, nothing can be created or
    /// removed there at all.
    pub fn writing(root: &Path) -> Self {
        #[cfg(unix)]
        return Self::set_modes(root, read_only_modes(root));
        #[cfg(windows)]
        Self::deny(root, "(OI)(CI)(WD,AD,DC)")
    }

    /// The directories come before what they contain.
    #[cfg(unix)]
    fn set_modes(path: &Path, wanted: Vec<(PathBuf, u32)>) -> Self {
        use std::fs::{self, Permissions};
        use std::os::unix::fs::PermissionsExt;

        let modes = wanted.iter().map(|(path, _)| {
            let old = fs::metadata(path).unwrap().permissions();
            (path.clone(), old)
        });
        let denied = Self {
            path: path.to_owned(),
            modes: modes.collect(),
        };
        // From the inside, because a directory without rights hides what it contains.
        for (path, mode) in wanted.into_iter().rev() {
            fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
        }
        denied
    }

    /// Denies the rights to everyone.
    #[cfg(windows)]
    fn deny(path: &Path, rights: &str) -> Self {
        icacls(path, &["/deny", &format!("*S-1-1-0:{rights}")]);
        Self {
            path: path.to_owned(),
            held: Vec::new(),
        }
    }

    /// Holds files or directories open, and lets others share them only as `share` says.
    #[cfg(windows)]
    fn hold(path: &Path, held: &[PathBuf], share: u32) -> Self {
        use std::os::windows::fs::OpenOptionsExt;

        /// Without it, a directory cannot be opened.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).share_mode(share);
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        let held = held.iter().map(|path| options.open(path).unwrap());
        Self {
            path: path.to_owned(),
            held: held.collect(),
        }
    }
}

impl Drop for Denied {
    fn drop(&mut self) {
        #[cfg(unix)]
        for (path, old) in &self.modes {
            let restored = std::fs::set_permissions(path, old.clone());
            restored.unwrap_or_else(|error| panic!("{}: {error}", self.path.display()));
        }
        // The handles are closed with the value.
        #[cfg(windows)]
        if self.held.is_empty() {
            icacls(&self.path, &["/remove:d", "*S-1-1-0"]);
        }
    }
}

#[cfg(unix)]
fn read_only_modes(path: &Path) -> Vec<(PathBuf, u32)> {
    if !path.is_dir() {
        return vec![(path.to_owned(), 0o444)];
    }
    let mut modes = vec![(path.to_owned(), 0o555)];
    for entry in std::fs::read_dir(path).unwrap() {
        modes.extend(read_only_modes(&entry.unwrap().path()));
    }
    modes
}

#[cfg(windows)]
fn icacls(path: &Path, arguments: &[&str]) {
    let system = std::env::var_os("SystemRoot").unwrap();
    let program = Path::new(&system).join("System32").join("icacls.exe");
    // `icacls` does not take `/` in a path.
    let path: PathBuf = path.components().collect();
    let output = std::process::Command::new(program)
        .arg(path)
        .args(arguments)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}
