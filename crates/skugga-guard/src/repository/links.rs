//! The links in the folder of a repository, behind which parts of it are elsewhere.

use std::io;
use std::path::Path;

use super::follow;
use crate::places::{Computer, LEVELS};

/// The files and folders of a repository that may not be lost. A restore does not read the
/// tombstones, but later backups do. Each folder is searched too, so that a link in place of a folder
/// of packs is found.
const FILE: &str = "repo.cfg";
const FOLDERS: [&str; 5] = ["packs", "index", "manifests", "tombstones", "locks"];

/// Where the links of the repository in `folder` lead to on this computer. Fails if that cannot be
/// found out for one of them.
///
/// A link in place of a single pack is not found, because a search of up to 256 folders could take
/// longer than a decision may. The restore itself refuses every such link, wherever it leads.
pub(super) fn places_behind<C: Computer>(computer: &C, folder: &str) -> io::Result<Vec<String>> {
    let mut places = Vec::new();
    for link in links_in(computer, folder)? {
        let name = computer.final_path(Path::new(&link))?;
        // A server follows its own links, and does not say where they lead to. They then count as a
        // part of the repository there.
        if !name.eq_ignore_ascii_case(&link) {
            let is_there = |folder: &Path| is_there(computer, folder);
            places.extend(follow(computer, name, &is_there, LEVELS)?);
        }
    }
    Ok(places)
}

fn links_in<C: Computer>(computer: &C, folder: &str) -> io::Result<Vec<String>> {
    let entries = computer.entries(Path::new(folder))?;
    let folder = folder.trim_end_matches('\\');
    let mut links = Vec::new();
    for entry in entries {
        let is_folder = FOLDERS
            .iter()
            .any(|name| entry.name.eq_ignore_ascii_case(name));
        let path = format!(r"{folder}\{}", entry.name);
        if is_folder {
            let inner = computer.entries(Path::new(&path))?.into_iter();
            let inner = inner.filter(|entry| entry.is_link);
            links.extend(inner.map(|entry| format!(r"{path}\{}", entry.name)));
        }
        if entry.is_link && (is_folder || entry.name.eq_ignore_ascii_case(FILE)) {
            links.push(path);
        }
    }
    Ok(links)
}

/// Whether this computer has the file or folder. Nothing in it says which repository it belongs to.
fn is_there<C: Computer>(computer: &C, path: &Path) -> io::Result<bool> {
    match computer.final_path(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        result => result.map(|_| true),
    }
}
