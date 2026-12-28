//! Keeps restores out of the repository, whatever path leads there.
//!
//! Links, mounts, `/dev/fd`, firmlinks and letter case give the same file many paths. So files
//! and directories are compared by identity. If a place that the repository uses cannot be
//! examined, every target is refused. What else is in its directory does not matter.
//!
//! On Windows, a source image is compared with the files of the repository in the same way.

#[cfg(any(windows, test))]
use std::fs::File;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};

use skugga_repo::error::StorageOp;

#[cfg(any(windows, test))]
use super::platform::examine;
use super::platform::{Examined, FileId, Links, examine_path};
use super::{directory_failed, examine_failed, is_absent, refused};
use crate::Error;

/// The directories in that of the repository. `packs` has further ones in it.
const DIRECTORIES: [&str; 6] = ["packs", "index", "manifests", "tombstones", "tmp", "locks"];

/// Refuses a directory of the repository and everything below one.
pub(super) fn expect_directory_outside(directory: &Path, repository: &Path) -> Result<(), Error> {
    let root =
        examine_path(repository, Links::Follow).map_err(|error| unknown(at(repository, &error)))?;
    let directories = directories(repository).map_err(unknown)?.into_iter();
    let mut inside: Vec<_> = directories.map(|(_, id)| id).collect();
    inside.push(root.id);
    // A directory that was replaced by a link has other parents than its path says.
    let directory = fs::canonicalize(directory).map_err(directory_failed)?;
    for parent in directory.ancestors() {
        let parent = examine_path(parent, Links::Follow).map_err(examine_failed)?;
        if inside.contains(&parent.id) {
            return Err(is_inside());
        }
    }
    Ok(())
}

/// Refuses an open file that is one of the repository. Its path does not tell that if a single
/// file is mounted, or if the repository has a link to it.
pub(super) fn expect_file_outside(file: FileId, repository: &Path) -> Result<(), Error> {
    if holds_file(repository, Some(file)).map_err(unknown)? {
        return Err(is_inside());
    }
    Ok(())
}

/// Whether an open source image is a file of the repository. A file system without file identity
/// gives none for any path of a file, so an image without one is none of the files that have one.
/// If a file of the repository has none either, this is an error.
#[cfg(any(windows, test))]
pub(crate) fn is_repository_file(image: &File, repository: &Path) -> Result<bool, Error> {
    let id = match examine(image) {
        Err(error) if error.kind() == io::ErrorKind::Unsupported => None,
        result => {
            let examined = result.map_err(|source| Error::Source { offset: 0, source })?;
            Some(examined.id)
        }
    };
    holds_file(repository, id).map_err(unknown)
}

/// Examines every file of the repository, unless `file` is found before.
fn holds_file(repository: &Path, file: Option<FileId>) -> io::Result<bool> {
    let is_in = |directory: &Path| -> io::Result<bool> {
        Ok(entries(directory)?
            .iter()
            .any(|(_, _, id)| Some(*id) == file))
    };
    // A running session moves files from `tmp` to the other directories. One that has already
    // left is found there, because those are listed later.
    if is_in(&repository.join("tmp"))? {
        return Ok(true);
    }
    let config = follow(&repository.join("repo.cfg"))?;
    if config.is_some_and(|it| Some(it.id) == file) {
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
        found.extend(follow(&path)?.map(|it| (path, it.metadata, it.id)));
    }
    let directories = found.into_iter().filter(|(_, it, _)| it.is_dir());
    Ok(directories.map(|(path, _, id)| (path, id)).collect())
}

/// What the names in a directory lead to; nothing if it does not exist.
fn entries(directory: &Path) -> io::Result<Vec<(PathBuf, Metadata, FileId)>> {
    // Asked first: whether a share is gone or only the directory, `read_dir` does not tell.
    if follow(directory)?.is_none() {
        return Ok(Vec::new());
    }
    let names = fs::read_dir(directory).map_err(|error| at(directory, &error))?;
    let mut found = Vec::new();
    for name in names {
        let path = name.map_err(|error| at(directory, &error))?.path();
        if let Some(it) = follow(&path)? {
            found.push((path, it.metadata, it.id));
        }
    }
    Ok(found)
}

/// What a path leads to; `None` if nothing has this name, which a running session can also have
/// removed since it was listed. A link to nothing is an error: what is created there later would
/// be in the repository.
fn follow(path: &Path) -> io::Result<Option<Examined>> {
    let is_removed = || matches!(fs::symlink_metadata(path), Err(error) if is_absent(&error));
    match examine_path(path, Links::Follow) {
        Err(error) if is_absent(&error) && is_removed() => Ok(None),
        result => result.map(Some).map_err(|error| at(path, &error)),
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

#[cfg(test)]
mod tests {
    use super::super::platform::fault::FAILING;
    use super::super::tests::link_to_file;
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
        link_to_file(&elsewhere.join("linked"), &repository.join("packs/ab/link"));
        let check = |path: &Path| {
            let file = File::options().write(true).open(path).unwrap();
            expect_file_outside(examine(&file).unwrap().id, &repository)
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

    /// A repository with a file in `tmp` that `image` is a hard link to.
    fn repository_with_linked_image(image: &Path) -> tempfile::TempDir {
        let repository = tempfile::tempdir().unwrap();
        for name in ["tmp", "packs"] {
            fs::create_dir(repository.path().join(name)).unwrap();
            fs::write(repository.path().join(name).join("file"), "").unwrap();
        }
        fs::hard_link(repository.path().join("tmp/file"), image).unwrap();
        repository
    }

    #[test]
    fn source_image_is_recognised_by_its_identity() {
        let directory = tempfile::tempdir().unwrap();
        let (linked, other) = (
            directory.path().join("linked"),
            directory.path().join("other"),
        );
        fs::write(&other, "").unwrap();
        let repository = repository_with_linked_image(&linked);
        let is_of_repository =
            |path: &Path| is_repository_file(&File::open(path).unwrap(), repository.path());

        assert!(is_of_repository(&linked).unwrap());
        assert!(is_of_repository(&repository.path().join("packs/file")).unwrap());
        assert!(!is_of_repository(&other).unwrap());
    }

    #[test]
    fn source_image_without_identity_is_refused_only_if_it_can_be_in_the_repository() {
        let directory = tempfile::tempdir().unwrap();
        let (linked, other) = (
            directory.path().join("linked"),
            directory.path().join("other"),
        );
        fs::write(&other, "").unwrap();
        let repository = repository_with_linked_image(&linked);
        let while_failing = |path: &Path, error: fn() -> io::Error| {
            let file = File::open(path).unwrap();
            FAILING.set(Some((examine(&file).unwrap().id, error)));
            let result = is_repository_file(&file, repository.path());
            FAILING.set(None);
            result
        };
        let no_identity = || io::ErrorKind::Unsupported.into();

        assert!(!while_failing(&other, no_identity).unwrap());
        // Neither the image nor the file in `tmp` has one.
        let result = while_failing(&linked, no_identity);
        assert!(matches!(result, Err(Error::Storage { .. })), "{result:?}");
        // Any other failure says nothing about the image.
        let result = while_failing(&other, || io::ErrorKind::TimedOut.into());
        assert!(matches!(result, Err(Error::Source { .. })), "{result:?}");
    }

    #[test]
    fn name_that_was_removed_is_no_error_but_a_link_to_nothing_is() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join("link");
        link_to_file(Path::new("absent"), &link);

        assert!(follow(&directory.path().join("absent")).unwrap().is_none());
        follow(&link).unwrap_err();
    }
}
