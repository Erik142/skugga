//! Finds the disks and volumes of the repository (BR-08).

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use skugga_os::VolumeExtent;

use crate::places::{Computer, LEVELS, Volumes, disks_below, volumes_below};

/// Where the volume of the repository is, and every volume that holds the file of a virtual disk
/// below it. Empty if the repository is on another computer. Takes at most five seconds.
#[cfg(windows)]
pub fn repository_volumes(repository: &RepositoryPlace) -> crate::Answer<Vec<VolumeExtent>> {
    let computer = std::sync::Arc::new(crate::windows::ThisComputer);
    let repository = repository.clone();
    crate::collect::Deadline::start().query(&computer, move |it| repository.volumes(it))
}

/// The repository that an operation uses. The guard finds out itself on which disks it is.
#[derive(Debug, Clone)]
pub struct RepositoryPlace {
    /// As the user named it.
    pub path: PathBuf,
    /// The id of the repository that is open.
    pub id: [u8; 16],
    /// Reads the id of the repository in a folder. `None` says that there is none, so whatever
    /// else keeps it from being read must be an error. If [`Self::path`] is on this computer and has
    /// another id than [`Self::id`], the place of the repository is unknown.
    pub read_id: fn(&Path) -> io::Result<Option<[u8; 16]>>,
}

impl RepositoryPlace {
    /// Empty if it is on another computer.
    pub(crate) fn disks<C: Computer>(&self, computer: &C) -> io::Result<Vec<u32>> {
        let folder = self.folder(computer)?;
        folder.map_or(Ok(Vec::new()), |it| disks_below(computer, &[it]))
    }

    /// Empty if it is on another computer.
    fn volumes<C: Volumes>(&self, computer: &C) -> io::Result<Vec<VolumeExtent>> {
        let folder = self.folder(computer)?;
        folder.map_or(Ok(Vec::new()), |it| volumes_below(computer, vec![it]))
    }

    /// Without any link. `None` if it is on another computer.
    fn folder<C: Computer>(&self, computer: &C) -> io::Result<Option<String>> {
        let name = resolve(computer, &self.path)?;
        let is_local = OnServer::parse(&name).is_none();
        if is_local && (self.read_id)(Path::new(&name))? != Some(self.id) {
            return Err(io::Error::other("not the folder of the open repository"));
        }
        self.follow(computer, name, LEVELS)
    }

    /// `name` is resolved. The caller has compared the id of a folder of this computer. `levels` is
    /// how many shares may still lead to each other.
    fn follow<C: Computer>(
        &self,
        computer: &C,
        name: String,
        levels: usize,
    ) -> io::Result<Option<String>> {
        let too_many = || io::Error::other("too many shares that lead to each other");
        let levels = levels.checked_sub(1).ok_or_else(too_many)?;
        let Some(place) = OnServer::parse(&name) else {
            return Ok(Some(name));
        };
        match self.find_here(computer, &place)? {
            Some(folder) => self.follow(computer, resolve(computer, &folder)?, levels),
            None => Ok(None),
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
    /// Returns `None` for every other path, for one that Windows would have to simplify first, and
    /// for a server that is not reached by SMB. The last two name no volume either, so nothing finds
    /// their disks.
    fn parse(path: &'a str) -> Option<Self> {
        let path = path
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| path.strip_prefix(r"\\"))?;
        let is_name = |name: &str| !matches!(name, "" | "." | ".." | "?") && !name.contains('/');
        if !path.trim_end_matches('\\').split('\\').all(is_name) {
            return None;
        }
        let (server, path) = path.split_once('\\')?;
        if !may_be_smb(server) {
            return None;
        }
        let (share, below) = path.split_once('\\').unwrap_or((path, ""));
        (!share.is_empty()).then_some(Self { share, below })
    }
}

/// Whether this can be the name of a computer. `host@SSL` and `host@8080` are servers for WebDAV,
/// and `wsl$` and `wsl.localhost` are the Linux systems of this computer.
fn may_be_smb(server: &str) -> bool {
    let is_plain = |it: char| it.is_ascii_alphanumeric() || matches!(it, '.' | '-' | '_');
    let name = server.trim_end_matches('.');
    server.chars().all(is_plain) && !name.eq_ignore_ascii_case("wsl.localhost")
}

#[cfg(test)]
mod tests;
