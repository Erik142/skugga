//! What is accepted as an image, and that it is not modified (image-backup FR-02, FR-03).
#![cfg(unix)]

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;

use std::fs::{self, File, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime};

use backup_content::read_streams;
use backup_run::{new_repository, run};
use images::{Image, noise};
use imgtool_engine::Error;
use imgtool_engine::image::ImageFile;
use imgtool_engine::report::Report;
use imgtool_repo::Repository;
use imgtool_repo::session::SessionOptions;
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;

/// Backs up what is at `path`. Fails the test if that takes more than 1 s.
fn back_up_in_time(path: &Path, repository: &Path) -> Result<Report, Error> {
    let (sender, result) = mpsc::channel();
    let paths: [PathBuf; 2] = [path.into(), repository.into()];
    thread::spawn(move || {
        let [path, repository] = paths;
        let repository = Repository::open(&repository).unwrap();
        let result = ImageFile::open(&path).and_then(|image| run(&image, &repository));
        // The receiver is gone if this took too long.
        let _ = sender.send(result);
    });
    result
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_else(|error| panic!("{path:?}: {error}"))
}

#[test]
fn source_is_never_modified() {
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("disk.img");
    let image = Image::new(&[noise(1, 3 * CHUNK), noise(2, CHUNK)]);
    fs::write(&path, &image.bytes).unwrap();
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let file = File::options().write(true).open(&path).unwrap();
    file.set_modified(long_ago).unwrap();
    drop(file);
    fs::set_permissions(&path, Permissions::from_mode(0o400)).unwrap();
    let (_directory, repository) = new_repository(CHUNK);

    let report = run(&ImageFile::open(&path).unwrap(), &repository).unwrap();

    assert_eq!(report.new_chunks, 4);
    let metadata = fs::metadata(&path).unwrap();
    assert_eq!(metadata.modified().unwrap(), long_ago);
    assert_eq!(metadata.permissions().mode() & 0o7777, 0o400);
    assert!(fs::read(&path).unwrap() == image.bytes);
}

/// Another session holds the writer lock, so a call that started one would get `Locked`.
#[test]
fn refuses_source_that_is_not_a_regular_file() {
    let directory = TempDir::new().unwrap();
    let path = |name| directory.path().join(name);
    let mkfifo = Command::new("mkfifo").arg(path("fifo")).status().unwrap();
    assert!(mkfifo.success());
    let _listener = UnixListener::bind(path("socket")).unwrap();
    symlink("/dev/zero", path("link to a device")).unwrap();
    symlink(path("fifo"), path("link to a FIFO")).unwrap();
    fs::write(path("image"), Image::new(&[noise(1, CHUNK)]).bytes).unwrap();
    let (root, repository) = new_repository(CHUNK);
    let _session = repository
        .start_session(&SessionOptions::default())
        .unwrap();

    for refused in [
        "/dev/zero".into(),
        path("fifo"),
        path("socket"),
        directory.path().into(),
        path("link to a device"),
        path("link to a FIFO"),
    ] {
        let result = back_up_in_time(&refused, root.path());
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{refused:?}: {result:?}"
        );
    }

    // A regular file gets as far as the lock.
    let result = back_up_in_time(&path("image"), root.path());
    assert!(matches!(result, Err(Error::Locked)), "{result:?}");
}

#[test]
fn link_to_a_regular_file_is_followed() {
    let directory = TempDir::new().unwrap();
    let content = noise(1, 2 * CHUNK);
    let image = Image::new(std::slice::from_ref(&content));
    fs::write(directory.path().join("disk.img"), image.bytes).unwrap();
    let link = directory.path().join("link");
    symlink("disk.img", &link).unwrap();
    let (_directory, repository) = new_repository(CHUNK);

    let report = run(&ImageFile::open(&link).unwrap(), &repository).unwrap();

    let streams = read_streams(&repository, &report.backup_id);
    assert!(streams[0].bytes == content);
}
