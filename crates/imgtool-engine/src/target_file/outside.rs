//! Keeps restores out of the repository, whatever path leads there.
//!
//! Links, mounts, `/dev/fd`, firmlinks and letter case give the same file many paths. So files
//! and directories are compared by identity. If a place that the repository uses cannot be
//! examined, every target is refused. What else is in its directory does not matter.

use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use imgtool_repo::error::StorageOp;

use super::platform::FileId;
use super::{directory_failed, refused};
use crate::Error;
use crate::error::TargetOp;

/// The directories in that of the repository. `packs` has further ones in it.
const DIRECTORIES: [&str; 6] = ["packs", "index", "manifests", "tombstones", "tmp", "locks"];

/// Refuses a directory of the repository and everything below one.
pub(super) fn expect_directory_outside(directory: &Path, repository: &Path) -> Result<(), Error> {
    let root = fs::metadata(repository).and_then(|root| FileId::of(&root));
    let root = root.map_err(|error| unknown(at(repository, &error)))?;
    let directories = directories(repository).map_err(unknown)?.into_iter();
    let mut inside: Vec<_> = directories.map(|(_, id)| id).collect();
    inside.push(root);
    // A directory that was replaced by a link has other parents than its path says.
    let directory = fs::canonicalize(directory).map_err(directory_failed)?;
    for parent in directory.ancestors() {
        let parent = fs::metadata(parent).and_then(|it| FileId::of(&it));
        if inside.contains(&parent.map_err(Error::target(TargetOp::Examine))?) {
            return Err(is_inside());
        }
    }
    Ok(())
}

/// Refuses an open file that is one of the repository. Its path does not tell that if a single
/// file is mounted, or if the repository has a link to it.
pub(super) fn expect_file_outside(file: &Metadata, repository: &Path) -> Result<(), Error> {
    let file = FileId::of(file).map_err(Error::target(TargetOp::Examine))?;
    if holds_file(repository, file).map_err(unknown)? {
        return Err(is_inside());
    }
    Ok(())
}

fn holds_file(repository: &Path, file: FileId) -> io::Result<bool> {
    let is_in = |directory: &Path| -> io::Result<bool> {
        Ok(entries(directory)?.iter().any(|(_, _, id)| *id == file))
    };
    // A running session moves files from `tmp` to the other directories. One that has already
    // left is found there, because those are listed later.
    if is_in(&repository.join("tmp"))? {
        return Ok(true);
    }
    let config = follow(&repository.join("repo.cfg"))?;
    if config.is_some_and(|(_, id)| id == file) {
        return Ok(true);
    }
    for (directory, _) in directories(repository)? {
        if is_in(&directory)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// All directories below that of a repository in which it keeps files. Each can be a link to
/// another place.
fn directories(repository: &Path) -> io::Result<Vec<(PathBuf, FileId)>> {
    let mut found = entries(&repository.join("packs"))?;
    for name in DIRECTORIES {
        let path = repository.join(name);
        found.extend(follow(&path)?.map(|(metadata, id)| (path, metadata, id)));
    }
    let directories = found.into_iter().filter(|(_, it, _)| it.is_dir());
    Ok(directories.map(|(path, _, id)| (path, id)).collect())
}

/// What the names in a directory lead to; nothing if it does not exist.
fn entries(directory: &Path) -> io::Result<Vec<(PathBuf, Metadata, FileId)>> {
    let names = match fs::read_dir(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        result => result.map_err(|error| at(directory, &error))?,
    };
    let mut found = Vec::new();
    for name in names {
        let path = name.map_err(|error| at(directory, &error))?.path();
        if let Some((metadata, id)) = follow(&path)? {
            found.push((path, metadata, id));
        }
    }
    Ok(found)
}

/// What a path leads to; `None` if nothing has this name, which a running session can also have
/// removed since it was listed. A link to nothing is an error: what is created there later would
/// be in the repository.
fn follow(path: &Path) -> io::Result<Option<(Metadata, FileId)>> {
    let is_removed =
        || matches!(fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound);
    match fs::metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound && is_removed() => Ok(None),
        result => result
            .and_then(|metadata| FileId::of(&metadata).map(|id| Some((metadata, id))))
            .map_err(|error| at(path, &error)),
    }
}

/// Adds the path that could not be examined.
fn at(path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

const fn is_inside() -> Error {
    refused("the target is inside the repository")
}

const fn unknown(source: io::Error) -> Error {
    Error::Storage {
        op: StorageOp::List,
        source,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::symlink;

    use super::*;

    /// A file can be mounted at a path that says nothing about the repository.
    #[test]
    fn open_file_of_the_repository_is_recognised() {
        let parent = tempfile::tempdir().unwrap();
        let repository = parent.path().join("repository");
        let elsewhere = parent.path().join("elsewhere");
        let names = [
            "repo.cfg",
            "packs/file",
            "packs/ab/file",
            "index/file",
            "manifests/file",
            "tombstones/file",
            "tmp/file",
            "locks/file",
        ];
        let inside = names.map(|name| repository.join(name));
        let outside = [elsewhere.join("file"), parent.path().join("file")];
        for path in inside.iter().chain(&outside) {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        fs::write(elsewhere.join("linked"), "").unwrap();
        symlink(elsewhere.join("linked"), repository.join("packs/ab/link")).unwrap();
        let check = |path: &Path| {
            let file = File::options().write(true).open(path).unwrap();
            expect_file_outside(&file.metadata().unwrap(), &repository)
        };

        for path in inside.iter().chain([&elsewhere.join("linked")]) {
            let result = check(path);
            assert!(
                matches!(result, Err(Error::InvalidArgument { .. })),
                "{path:?}: {result:?}"
            );
        }
        for path in &outside {
            check(path).unwrap();
        }
    }

    #[test]
    fn name_that_was_removed_is_no_error_but_a_link_to_nothing_is() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("link");
        symlink("absent", &link).unwrap();

        assert!(follow(&directory.path().join("absent")).unwrap().is_none());
        follow(&link).unwrap_err();
    }
}
