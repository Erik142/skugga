//! Paths of devices and streams are refused before anything is opened (windows-storage FR-17).
//!
//! The only devices that exist and are named here are the null device and the console.
#![cfg(windows)]

use std::ffi::OsString;
use std::fmt::Debug;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use skugga_engine::Error;
use skugga_engine::image::ImageFile;
use skugga_engine::target_file::{Existing, TargetFile};
use tempfile::TempDir;

/// Fails the test if `open` takes more than 1 s, which a device may do.
fn in_time<T: Send + 'static>(path: &Path, open: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, result) = mpsc::channel();
    // The receiver is gone if this took too long.
    thread::spawn(move || drop(sender.send(open())));
    result
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_else(|error| panic!("{path:?}: {error}"))
}

/// The results of opening a path in every way that a user can choose.
fn open_in_every_way(path: &Path, repository: &Path) -> [Result<(), Error>; 3] {
    let open_target = |existing| {
        let paths: [PathBuf; 2] = [path.into(), repository.into()];
        in_time(path, move || {
            TargetFile::open(&paths[0], &paths[1], existing).map(drop)
        })
    };
    let image = path.to_owned();
    [
        in_time(path, move || ImageFile::open(&image).map(drop)),
        open_target(Existing::Refuse),
        open_target(Existing::Overwrite),
    ]
}

#[track_caller]
fn assert_refused(result: &Result<(), Error>, expected: &str, case: impl Debug) {
    assert!(
        matches!(result, Err(Error::InvalidArgument { detail }) if *detail == expected),
        "{case:?}: {result:?}"
    );
}

fn names_in(directory: &Path) -> Vec<OsString> {
    let entries = fs::read_dir(directory).unwrap();
    let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    names
}

/// A drive letter without a volume, also not one without a medium.
fn unused_letter() -> char {
    const ERROR_PATH_NOT_FOUND: i32 = 3;
    let is_unused = |letter: &char| {
        let root = fs::metadata(format!(r"{letter}:\"));
        root.is_err_and(|error| error.raw_os_error() == Some(ERROR_PATH_NOT_FOUND))
    };
    ('D'..='Z').rev().find(is_unused).unwrap()
}

/// windows-storage AC-22.
#[test]
fn refuses_device_and_stream_paths() {
    let repository = TempDir::new().unwrap();
    let directory = TempDir::new().unwrap();
    let path = |name: &str| directory.path().join(name);
    fs::write(path("disk.img"), "precious").unwrap();
    let volume = format!(r"\\.\{}:", unused_letter());
    let devices = [
        r"\\.\PhysicalDrive9999".into(),
        r"\\?\Volume{00000000-0000-0000-0000-000000000000}".into(),
        volume.into(),
        r"\\?\GLOBALROOT\Device\Null".into(),
        "NUL".into(),
        "CON".into(),
        path("NUL"),
        path("CON"),
        path("NUL.img"),
        path("NUL."),
        path("CON "),
    ];
    let streams = ["disk.img:stream", "disk.img::$DATA", "absent.img:stream"].map(path);
    let relative = PathBuf::from("disk.img:stream");

    let device = "the path names a device";
    let stream = "the path names an alternate data stream";
    let devices = devices.into_iter().map(|path| (path, device));
    let streams = streams.into_iter().chain([relative]);
    for (path, expected) in devices.chain(streams.map(|path| (path, stream))) {
        for result in open_in_every_way(&path, repository.path()) {
            assert_refused(&result, expected, &path);
        }
    }

    assert_eq!(names_in(directory.path()), ["disk.img"]);
    assert_eq!(fs::read(path("disk.img")).unwrap(), b"precious");
    let stream = File::open(path("disk.img:stream")).unwrap_err();
    assert_eq!(stream.kind(), ErrorKind::NotFound);
    assert!(!Path::new("disk.img").exists());
}

/// Windows would look for another name, and the file could not be opened in the usual way.
#[test]
fn target_name_with_an_end_that_windows_leaves_out_is_refused() {
    let repository = TempDir::new().unwrap();
    let directory = TempDir::new().unwrap();
    fs::write(directory.path().join("disk.img"), "precious").unwrap();

    for name in ["disk.img.", "disk.img ", "new.", "new "] {
        let path = directory.path().join(name);
        for result in &open_in_every_way(&path, repository.path())[1..] {
            let expected = "the target name ends with a dot or a space";
            assert_refused(result, expected, &path);
        }
    }

    assert_eq!(names_in(directory.path()), ["disk.img"]);
    assert_eq!(
        fs::read(directory.path().join("disk.img")).unwrap(),
        b"precious"
    );
}

#[test]
fn verbatim_and_relative_paths_of_files_are_accepted() {
    let repository = TempDir::new().unwrap();
    let directory = TempDir::new().unwrap();
    fs::write(directory.path().join("disk.img"), "").unwrap();
    // `\\?\C:\...`
    let verbatim = fs::canonicalize(directory.path()).unwrap();
    assert!(verbatim.to_str().unwrap().starts_with(r"\\?\"));

    for path in [directory.path(), &verbatim].map(|it| it.join("disk.img")) {
        ImageFile::open(&path).unwrap();
        TargetFile::open(&path, repository.path(), Existing::Overwrite).unwrap();
    }
    ImageFile::open(Path::new("Cargo.toml")).unwrap();
}
