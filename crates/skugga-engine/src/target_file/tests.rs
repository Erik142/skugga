//! What appears at the path between looking at it and opening it.

#[cfg(windows)]
mod windows;

use super::flush::log;
use super::platform::fault;
use super::*;

/// The path `destination` can be relative to the directory of the link.
pub(super) fn link_to_file(destination: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(destination, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(destination, link).unwrap();
}

fn link_to_directory(destination: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(destination, link).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(destination, link).unwrap();
}

fn id_of(path: &Path) -> FileId {
    examine_path(path, Links::Follow).unwrap().id
}

#[test]
fn link_that_appeared_is_not_followed() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    fs::write(path("precious"), "precious").unwrap();
    link_to_file(Path::new("precious"), &path("link"));
    let found = id_of(&path("precious"));

    open_existing(&path("precious"), found).unwrap();
    let result = open_existing(&path("link"), found);

    // Windows opens the link itself, others open nothing.
    let is_refused = if cfg!(windows) {
        matches!(result, Err(Error::InvalidArgument { .. }))
    } else {
        matches!(result, Err(Error::Target { .. }))
    };
    assert!(is_refused, "{result:?}");
}

#[cfg(unix)]
#[test]
fn fifo_that_appeared_is_refused_without_waiting() {
    use std::process::Command;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    let directory = tempfile::tempdir().unwrap();
    let (fifo, file) = (directory.path().join("fifo"), directory.path().join("file"));
    fs::write(&file, "").unwrap();
    let found = id_of(&file);
    let mkfifo = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(mkfifo.success());

    let (sender, result) = mpsc::channel();
    // The receiver is gone if this took too long.
    thread::spawn(move || drop(sender.send(open_existing(&fifo, found))));

    let result = result.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(matches!(result, Err(Error::Target { .. })), "{result:?}");
}

#[test]
fn file_that_took_the_place_of_another_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    fs::write(path("found"), "").unwrap();
    fs::write(path("precious"), "precious").unwrap();
    let found = id_of(&path("found"));

    let result = open_existing(&path("precious"), found);

    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
}

#[test]
fn directory_that_took_the_place_of_another_is_refused() {
    let parent = tempfile::tempdir().unwrap();
    let path = |name| parent.path().join(name);
    fs::create_dir(path("found")).unwrap();
    fs::create_dir(path("other")).unwrap();
    link_to_directory(Path::new("found"), &path("link"));
    let found = id_of(&path("link"));
    let expected = path("found").canonicalize().unwrap();
    assert_eq!(resolve(&path("link"), found).unwrap(), expected);

    if cfg!(windows) {
        fs::remove_dir(path("link")).unwrap();
    } else {
        fs::remove_file(path("link")).unwrap();
    }
    link_to_directory(Path::new("other"), &path("link"));
    let result = resolve(&path("link"), found);

    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{result:?}"
    );
}

const GEOMETRY: DiskGeometry = DiskGeometry {
    len: 4,
    sector_size: 512,
};

#[test]
fn nothing_is_written_before_the_target_is_prepared() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("disk.img");
    fs::write(&path, "precious").unwrap();
    let repository = tempfile::tempdir().unwrap();
    let mut target = TargetFile::open(&path, repository.path(), Existing::Overwrite).unwrap();

    target.write_zeros(0, 1).unwrap_err();
    target.write_at(0, b"new").unwrap_err();
    // On Windows, nobody can read the file while it is locked.
    drop(target);
    assert_eq!(fs::read(&path).unwrap(), b"precious");

    let mut target = TargetFile::open(&path, repository.path(), Existing::Overwrite).unwrap();
    target.prepare(GEOMETRY).unwrap();
    target.write_at(1, b"new").unwrap();
    drop(target);
    assert_eq!(fs::read(&path).unwrap(), b"\0new");
}

/// The flushes that preparing and flushing a target make.
fn flushes_of(existing: bool) -> Vec<Flushed> {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("disk.img");
    if existing {
        fs::write(&path, "old").unwrap();
    }
    let repository = tempfile::tempdir().unwrap();
    let mut target = TargetFile::open(&path, repository.path(), Existing::Overwrite).unwrap();
    log::FLUSHES.take();
    target.prepare(GEOMETRY).unwrap();
    target.flush().unwrap();
    log::FLUSHES.take()
}

#[test]
fn directory_and_target_are_flushed_for_new_and_existing_files() {
    use Flushed::{Directory, Target};
    assert_eq!(flushes_of(false), [Directory, Directory, Target]);
    // The name of an existing file can be from a restore that was killed before it flushed it.
    assert_eq!(flushes_of(true), [Target, Directory, Target]);
}

#[test]
fn file_system_that_cannot_flush_is_refused_before_anything_changes() {
    for unsupported in [Flushed::Target, Flushed::Directory] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("disk.img");
        fs::write(&path, "precious").unwrap();
        let repository = tempfile::tempdir().unwrap();
        let mut target = TargetFile::open(&path, repository.path(), Existing::Overwrite).unwrap();

        log::UNSUPPORTED.set(Some(unsupported));
        let result = target.prepare(GEOMETRY);
        log::UNSUPPORTED.set(None);

        assert!(
            matches!(result, Err(Error::Target { .. })),
            "{unsupported:?}: {result:?}"
        );
        assert_eq!(fs::read(&path).unwrap(), b"precious");
    }
}

#[test]
fn nothing_is_created_if_the_directory_cannot_be_flushed() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("disk.img");
    let repository = tempfile::tempdir().unwrap();
    let mut target = TargetFile::open(&path, repository.path(), Existing::Refuse).unwrap();

    log::UNSUPPORTED.set(Some(Flushed::Directory));
    let result = target.prepare(GEOMETRY);
    log::UNSUPPORTED.set(None);

    assert!(matches!(result, Err(Error::Target { .. })), "{result:?}");
    assert!(!path.exists());
}

/// Runs `action` while asking for the identity of the file or directory at `path` fails.
fn while_failing<T>(path: &Path, error: fn() -> io::Error, action: impl FnOnce() -> T) -> T {
    fault::FAILING.set(Some((id_of(path), error)));
    let result = action();
    fault::FAILING.set(None);
    result
}

fn no_identity() -> io::Error {
    ErrorKind::Unsupported.into()
}

/// What `ERROR_NETNAME_DELETED` is on Windows.
fn lost_share() -> io::Error {
    io::Error::from_raw_os_error(64)
}

/// windows-storage AC-23.
#[test]
fn target_without_identity_is_refused() {
    let repository = tempfile::tempdir().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let (new, old) = (directory.path().join("new"), directory.path().join("old"));
    fs::write(&old, "precious").unwrap();
    let open = |path: &Path| TargetFile::open(path, repository.path(), Existing::Overwrite);
    let assert_refused = |result: Result<(), Error>, case: &str| {
        let is_refused = matches!(result, Err(Error::Unsupported { .. }));
        assert!(is_refused, "{case}: {result:?}");
        assert!(!new.exists(), "{case}");
        assert_eq!(fs::read(&old).unwrap(), b"precious", "{case}");
    };

    for path in [&new, &old] {
        let opened = while_failing(directory.path(), no_identity, || open(path).map(drop));
        assert_refused(opened, "directory");
        let mut target = open(path).unwrap();
        let prepared = while_failing(directory.path(), no_identity, || target.prepare(GEOMETRY));
        drop(target);
        assert_refused(prepared, "directory, when prepared");
    }

    let opened = while_failing(&old, no_identity, || open(&old).map(drop));
    assert_refused(opened, "file");
    let mut target = open(&old).unwrap();
    let prepared = while_failing(&old, no_identity, || target.prepare(GEOMETRY));
    drop(target);
    assert_refused(prepared, "file, when prepared");
}

/// Then it is not known whether the target belongs to the repository.
#[test]
fn repository_that_cannot_be_examined_is_an_error_of_the_storage() {
    let repository = tempfile::tempdir().unwrap();
    let packs = repository.path().join("packs");
    fs::create_dir(&packs).unwrap();
    let pack = packs.join("pack");
    fs::write(&pack, "").unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("disk.img");
    fs::write(&path, "precious").unwrap();
    let open = || TargetFile::open(&path, repository.path(), Existing::Overwrite);

    let places = [repository.path(), &packs, &pack];
    for (place, error) in places.into_iter().flat_map(|place| {
        [
            (place, lost_share as fn() -> io::Error),
            (place, no_identity),
        ]
    }) {
        let opened = while_failing(place, error, || open().map(drop));
        let mut target = open().unwrap();
        let checked = while_failing(place, error, || target.expect_outside(repository.path()));
        let prepared = while_failing(place, error, || target.prepare(GEOMETRY));
        drop(target);
        for result in [opened, checked, prepared] {
            let is_storage = matches!(result, Err(Error::Storage { .. }));
            assert!(is_storage, "{place:?}: {result:?}");
        }
        assert_eq!(fs::read(&path).unwrap(), b"precious");
    }
}

#[test]
fn only_a_missing_file_is_absent() {
    let is_absent = |code| super::is_absent(&io::Error::from_raw_os_error(code));
    assert!(is_absent(2));
    // Windows: a missing directory, and shares that are gone. `std` calls them all "not found".
    for code in [3, 53, 67] {
        assert!(!is_absent(code), "{code}");
    }
}
