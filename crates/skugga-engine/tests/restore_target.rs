//! What is accepted as a target of a restore (image-restore FR-08 to FR-10, FR-17, FR-21).

#[path = "support/after_change.rs"]
mod after_change;
#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;
#[path = "support/links.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod links;
#[path = "support/listing.rs"]
mod listing;
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;

#[cfg(unix)]
use std::env;
use std::fmt::Debug;
use std::fs;
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::fs::Permissions;
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use after_change::{Change, after_change, relative_listing};
use links::symlink;
use listing::listing;
use restored_image::assert_same_image;
use skugga_engine::Error;
use skugga_engine::report::RestoreReport;
use skugga_engine::target_file::Existing;
use stored_backup::StoredBackup;
use tempfile::TempDir;

#[track_caller]
fn assert_refused<T: Debug>(result: &Result<T, Error>, case: impl Debug) {
    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{case:?}: {result:?}"
    );
}

/// Restores over what is at `path`. Fails the test if that takes more than 1 s.
fn overwrite_in_time(backup: &Arc<StoredBackup>, path: &Path) -> Result<RestoreReport, Error> {
    let (sender, result) = mpsc::channel();
    let (backup, target) = (Arc::clone(backup), path.to_owned());
    thread::spawn(move || {
        // The receiver is gone if this took too long.
        let _ = sender.send(backup.restore(&target, Existing::Overwrite));
    });
    result
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_else(|error| panic!("{path:?}: {error}"))
}

/// A device, a FIFO, a socket and a directory below `directory`, and what keeps the socket open.
#[cfg(unix)]
fn not_regular(directory: &Path) -> (Vec<PathBuf>, UnixListener) {
    let path = |name| directory.join(name);
    let mkfifo = Command::new("mkfifo").arg(path("fifo")).status().unwrap();
    assert!(mkfifo.success());
    let listener = UnixListener::bind(path("socket")).unwrap();
    fs::create_dir(path("directory")).unwrap();
    let targets = vec![
        "/dev/null".into(),
        path("fifo"),
        path("socket"),
        path("directory"),
    ];
    (targets, listener)
}

/// A directory below `directory`. Windows has no FIFOs or socket files to open, and
/// `device_paths.rs` has its devices.
#[cfg(windows)]
fn not_regular(directory: &Path) -> (Vec<PathBuf>, ()) {
    let path = directory.join("directory");
    fs::create_dir(&path).unwrap();
    (vec![path], ())
}

/// Opening a FIFO for writing would wait for a reader, or fail with another error if told not
/// to wait. So the refusal shows that such a path is not opened, nor is a device.
#[test]
fn refuses_target_that_is_not_a_regular_file() {
    let backup = Arc::new(StoredBackup::new());
    let directory = TempDir::new().unwrap();
    let (targets, _open) = not_regular(directory.path());
    let before = listing(directory.path());

    for refused in targets {
        assert_refused(&overwrite_in_time(&backup, &refused), refused);
    }

    assert_eq!(listing(directory.path()), before);
}

#[test]
fn refuses_linked_target() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let path = |name| directory.path().join(name);
    fs::write(path("precious"), "precious").unwrap();
    let device = if cfg!(windows) {
        r"\\.\NUL"
    } else {
        "/dev/null"
    };
    symlink("precious", path("to a file")).unwrap();
    symlink(device, path("to a device")).unwrap();
    symlink("absent", path("to nothing")).unwrap();
    #[cfg(windows)]
    {
        fs::create_dir(path("directory")).unwrap();
        links::junction(&path("directory"), &path("junction"));
        links::junction(&path("absent"), &path("junction to nothing"));
    }
    let before = listing(directory.path());

    let mut names = vec!["to a file", "to a device", "to nothing"];
    if cfg!(windows) {
        names.extend(["junction", "junction to nothing"]);
    }
    for link in names {
        assert_refused(&backup.restore(&path(link), Existing::Overwrite), link);
    }

    assert_eq!(listing(directory.path()), before);
}

#[test]
fn existing_target_needs_overwrite() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("disk.img");
    let image = &backup.image;
    for old in [vec![], vec![0xDB; 1000], vec![0xDB; image.len() + 5000]] {
        let case = format!("{} old bytes", old.len());
        fs::write(&path, &old).unwrap();

        assert_refused(&backup.restore(&path, Existing::Refuse), &case);
        assert!(fs::read(&path).unwrap() == old, "{case}: changed");
        // Looking at the target does not change it either.
        drop(backup.open(&path, Existing::Overwrite).unwrap());
        assert!(fs::read(&path).unwrap() == old, "{case}: changed");

        backup.restore(&path, Existing::Overwrite).unwrap();
        assert_same_image(&fs::read(&path).unwrap(), image, &case);
    }
}

#[test]
fn absent_target_is_created_with_either_choice() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    for (name, existing) in [("a", Existing::Refuse), ("b", Existing::Overwrite)] {
        let path = directory.path().join(name);
        backup.restore(&path, existing).unwrap();
        assert_same_image(&fs::read(&path).unwrap(), &backup.image, name);
    }
}

fn some_pack(repository: &Path) -> PathBuf {
    let files = listing(repository).into_keys();
    let mut packs = files.filter(|path| path.extension().is_some_and(|it| it == "pack"));
    packs.next().unwrap()
}

#[test]
fn refuses_target_with_several_hard_links() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let path = |name| directory.path().join(name);
    fs::hard_link(some_pack(backup.root.path()), path("pack")).unwrap();
    fs::write(path("first"), "precious").unwrap();
    fs::hard_link(path("first"), path("second")).unwrap();
    let before = [backup.root.path(), directory.path()].map(listing);

    for name in ["pack", "first", "second"] {
        assert_refused(&backup.restore(&path(name), Existing::Overwrite), name);
    }

    assert_eq!([backup.root.path(), directory.path()].map(listing), before);
}

/// Tells the child process where to restore to.
#[cfg(unix)]
const CHILD_DIRECTORY: &str = "SKUGGA_TEST_CHILD_DIRECTORY";

#[cfg(unix)]
#[test]
fn restored_file_is_private() {
    if let Some(directory) = env::var_os(CHILD_DIRECTORY) {
        let path = |name| Path::new(&directory).join(name);
        let backup = StoredBackup::new();
        backup.restore(&path("new"), Existing::Refuse).unwrap();
        backup.restore(&path("old"), Existing::Overwrite).unwrap();
        File::create_new(path("other")).unwrap();
        return;
    }
    let directory = TempDir::new().unwrap();
    let path = |name| directory.path().join(name);
    fs::write(path("old"), "old").unwrap();
    fs::set_permissions(path("old"), Permissions::from_mode(0o664)).unwrap();

    // The umask belongs to the process, which other tests share.
    let child = Command::new("sh")
        .args(["-c", "umask 022 && exec \"$@\"", "sh"])
        .arg(env::current_exe().unwrap())
        .args(["--exact", "restored_file_is_private", "--nocapture"])
        .env(CHILD_DIRECTORY, directory.path())
        .output()
        .unwrap();
    assert!(child.status.success(), "{child:?}");

    let mode = |name| fs::metadata(path(name)).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode("other"), 0o644, "the umask was not set");
    assert_eq!(mode("new"), 0o600);
    assert_eq!(mode("old"), 0o664);
}

/// What the target became after it was checked, and before the restore began to write.
#[test]
fn target_that_changed_since_it_was_checked_is_refused() {
    let cases: [(&str, bool, Change); 8] = [
        ("file appeared", false, |path| fs::write(path, "precious")),
        ("link appeared", false, |path| {
            symlink("linked", path)?;
            fs::write(path, "precious")
        }),
        ("link to nothing appeared", false, |path| {
            symlink("linked", path)
        }),
        ("second name appeared", true, |path| {
            fs::hard_link(path, path.with_extension("second"))
        }),
        // Everything would be written to a file that nobody can find.
        ("file was removed", true, |path| fs::remove_file(path)),
        ("file was renamed", true, |path| {
            fs::rename(path, path.with_extension("renamed"))
        }),
        ("file was replaced", true, |path| {
            fs::rename(path, path.with_extension("renamed"))?;
            fs::write(path, "other")
        }),
        ("file was replaced by a link to it", true, |path| {
            fs::rename(path, path.with_extension("renamed"))?;
            symlink("disk.renamed", path)
        }),
    ];
    let backup = StoredBackup::new();
    for (case, exists, change) in cases {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("disk.img");
        if exists {
            fs::write(&path, "precious").unwrap();
        }
        let mut target = backup.open(&path, Existing::Overwrite).unwrap();
        change(&path).unwrap();

        assert_refused(&backup.restore_to(&mut target), case);

        // Windows lets nobody else read a file while it is locked.
        drop(target);
        let expected = after_change(exists, change);
        assert_eq!(relative_listing(directory.path()), expected, "{case}");
    }
}

#[test]
fn path_that_does_not_name_a_file_is_refused() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let path = |name| directory.path().join(name);
    fs::create_dir_all(path("directory/inner")).unwrap();
    fs::write(path("precious"), "precious").unwrap();
    symlink("precious", path("link")).unwrap();
    let inner = Path::new("directory").join("inner");
    symlink(inner, path("linked directory")).unwrap();
    let before = listing(directory.path());

    // Windows takes `name/..` out of a path by its text, so these two name `new` there.
    let through_dots: &[_] = if cfg!(windows) {
        &[]
    } else {
        &["missing/../new", "precious/../new"]
    };
    for &name in through_dots.iter().chain(&[
        "missing/new",
        "precious/new",
        "new/",
        "new/.",
        "precious/",
        "precious/.",
        "link/",
        "link/.",
        "directory/",
        "directory/..",
        "linked directory/",
        "linked directory/..",
    ]) {
        assert_refused(&backup.restore(&path(name), Existing::Overwrite), name);
    }
    for name in ["", ".", "..", "/", "/.."] {
        let result = backup.restore(Path::new(name), Existing::Overwrite);
        assert_refused(&result, name);
    }

    assert_eq!(listing(directory.path()), before);
}

/// An open file keeps its own position and flags, such as to write only at the end.
#[cfg(unix)]
#[test]
fn path_to_an_open_file_is_refused() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("log");
    fs::write(&path, "precious").unwrap();
    let file = File::options().append(true).open(&path).unwrap();
    let open_file = format!("/dev/fd/{}", file.as_raw_fd());

    let result = backup.restore(Path::new(&open_file), Existing::Overwrite);

    assert_refused(&result, open_file);
    assert_eq!(fs::read(&path).unwrap(), b"precious");
}

/// The name of a new file is only safe from a power failure once its directory was flushed. That
/// needs the right to read it, which is found out before anything is created.
#[cfg(unix)]
#[test]
fn new_target_needs_a_directory_that_can_be_flushed() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let set_mode = |mode| fs::set_permissions(directory.path(), Permissions::from_mode(mode));
    set_mode(0o300).unwrap();
    if fs::read_dir(directory.path()).is_ok() {
        println!("NOT APPLICABLE: this user may read everything");
        return;
    }

    let result = backup.restore(&directory.path().join("disk.img"), Existing::Refuse);

    set_mode(0o700).unwrap();
    assert!(matches!(result, Err(Error::Target { .. })), "{result:?}");
    assert!(listing(directory.path()).is_empty());
}

/// Mode 0600 does not keep others out of a whole disk image if the directory hands down an entry
/// that lets them in (FR-17, RESTORE-2).
#[cfg(target_os = "macos")]
#[test]
fn restored_file_has_no_inherited_access_control_entry() {
    let directory = TempDir::new().unwrap();
    let entry = "everyone allow read,file_inherit,directory_inherit";
    let chmod = Command::new("/bin/chmod")
        .args(["+a", entry])
        .arg(directory.path())
        .status();
    assert!(chmod.unwrap().success());
    let target = directory.path().join("new");

    StoredBackup::new()
        .restore(&target, Existing::Refuse)
        .unwrap();

    let listing = Command::new("/bin/ls")
        .arg("-le")
        .arg(&target)
        .output()
        .unwrap();
    let listing = String::from_utf8(listing.stdout).unwrap();
    assert!(!listing.contains("everyone"), "{listing}");
}
