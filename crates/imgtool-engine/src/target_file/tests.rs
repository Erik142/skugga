//! What appears at the path between looking at it and opening it.

use std::os::unix::fs::symlink;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::flush::log;
use super::*;

#[test]
fn link_that_appeared_is_not_followed() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    fs::write(path("precious"), "precious").unwrap();
    symlink("precious", path("link")).unwrap();
    let found = fs::metadata(path("precious")).unwrap();

    open_existing(&path("precious"), &found).unwrap();
    let result = open_existing(&path("link"), &found);

    assert!(matches!(result, Err(Error::Target { .. })), "{result:?}");
}

#[test]
fn fifo_that_appeared_is_refused_without_waiting() {
    let directory = tempfile::tempdir().unwrap();
    let (fifo, file) = (directory.path().join("fifo"), directory.path().join("file"));
    fs::write(&file, "").unwrap();
    let found = fs::metadata(&file).unwrap();
    let mkfifo = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(mkfifo.success());

    let (sender, result) = mpsc::channel();
    // The receiver is gone if this took too long.
    thread::spawn(move || drop(sender.send(open_existing(&fifo, &found))));

    let result = result.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(matches!(result, Err(Error::Target { .. })), "{result:?}");
}

#[test]
fn file_that_took_the_place_of_another_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    fs::write(path("found"), "").unwrap();
    fs::write(path("precious"), "precious").unwrap();
    let found = fs::metadata(path("found")).unwrap();

    let result = open_existing(&path("precious"), &found);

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
    symlink("found", path("link")).unwrap();
    let found = fs::metadata(path("link")).unwrap();
    let expected = path("found").canonicalize().unwrap();
    assert_eq!(resolve(&path("link"), &found).unwrap(), expected);

    fs::remove_file(path("link")).unwrap();
    symlink("other", path("link")).unwrap();
    let result = resolve(&path("link"), &found);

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
    assert_eq!(fs::read(&path).unwrap(), b"precious");

    target.prepare(GEOMETRY).unwrap();
    target.write_at(1, b"new").unwrap();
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
