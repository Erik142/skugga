//! Finds the disks of the repository (BR-08).

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use crate::places::{Computer, LEVELS, disks_below};

/// The repository that an operation uses. The guard finds out itself on which disks it is.
#[derive(Debug, Clone)]
pub struct RepositoryPlace {
    /// As the user named it.
    pub path: PathBuf,
    /// The id of the repository that is open.
    pub id: [u8; 16],
    /// Reads the id of the repository in a folder. `None` says that there is none, so whatever
    /// else keeps it from being read must be an error.
    pub read_id: fn(&Path) -> io::Result<Option<[u8; 16]>>,
}

impl RepositoryPlace {
    /// Empty if it is on another computer.
    pub(crate) fn disks<C: Computer>(&self, computer: &C) -> io::Result<Vec<u32>> {
        self.disks_of(computer, &self.path, LEVELS)
    }

    /// `levels` is how many shares may still lead to each other.
    fn disks_of<C: Computer>(
        &self,
        computer: &C,
        folder: &Path,
        levels: usize,
    ) -> io::Result<Vec<u32>> {
        let too_many = || io::Error::other("too many shares that lead to each other");
        let levels = levels.checked_sub(1).ok_or_else(too_many)?;
        let name = resolve(computer, folder)?;
        let Some(place) = OnServer::parse(&name) else {
            return disks_below(computer, &[name]);
        };
        match self.find_here(computer, &place)? {
            Some(folder) => self.disks_of(computer, &folder, levels),
            None => Ok(Vec::new()),
        }
    }

    /// The folder of this computer that is shared under the same name, if the repository is in it.
    /// Which computer the server is does not matter, because it can have any number of names.
    fn find_here<C: Computer>(
        &self,
        computer: &C,
        place: &OnServer,
    ) -> io::Result<Option<PathBuf>> {
        let Some(shared) = computer.shared_folder(place.share)? else {
            return Ok(None);
        };
        let shared = computer.final_path(Path::new(&shared))?;
        let shared = shared.trim_end_matches('\\');
        let folder = PathBuf::from(format!(r"{shared}\{}", place.below));
        match (self.read_id)(&folder) {
            Ok(found) if found != Some(self.id) => Ok(None),
            // One that cannot be examined counts too.
            Ok(_) | Err(_) => Ok(Some(folder)),
        }
    }
}

fn resolve<C: Computer>(computer: &C, path: &Path) -> io::Result<String> {
    match computer.final_path(path) {
        // There is no link to follow on a server that is not there.
        Err(error) if error.kind() == ErrorKind::HostUnreachable => {
            let name = path.to_str().filter(|it| OnServer::parse(it).is_some());
            name.map(str::to_owned).ok_or(error)
        }
        result => result,
    }
}

/// A path on a server, without the name of the server.
struct OnServer<'a> {
    share: &'a str,
    /// Empty for the shared folder itself.
    below: &'a str,
}

impl<'a> OnServer<'a> {
    /// Returns `None` for every other path, and for one that Windows would have to simplify first.
    fn parse(path: &'a str) -> Option<Self> {
        let path = path
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| path.strip_prefix(r"\\"))?;
        let is_name = |name: &str| !matches!(name, "" | "." | ".." | "?") && !name.contains('/');
        if !path.trim_end_matches('\\').split('\\').all(is_name) {
            return None;
        }
        let (_, path) = path.split_once('\\')?;
        let (share, below) = path.split_once('\\').unwrap_or((path, ""));
        (!share.is_empty()).then_some(Self { share, below })
    }
}

#[cfg(test)]
mod tests;
