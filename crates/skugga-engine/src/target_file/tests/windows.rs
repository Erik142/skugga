//! What only Windows has: junctions, streams, administrative shares and the sparse flag.

use std::os::windows::fs::MetadataExt;
use std::path::Component;
use std::process::Command;

use tempfile::TempDir;

use super::*;

const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;

/// The same path through the administrative share of its drive, which needs an administrator.
fn over_smb(path: &Path) -> PathBuf {
    let mut components = path.components();
    let Some(Component::Prefix(drive)) = components.next() else {
        panic!("no drive in {}", path.display());
    };
    let drive = drive.as_os_str().to_str().unwrap().replace(':', "$");
    let root = PathBuf::from(format!(r"\\localhost\{drive}\"));
    root.join(components.as_path().strip_prefix(r"\").unwrap())
}

fn junction(destination: &Path, link: &Path) {
    let mut command = Command::new("cmd");
    command.args(["/c", "mklink", "/J"]).arg(link);
    let output = command.arg(destination).output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// A directory with a file at `packs/pack`.
fn repository() -> TempDir {
    let repository = tempfile::tempdir().unwrap();
    fs::create_dir(repository.path().join("packs")).unwrap();
    fs::write(repository.path().join("packs/pack"), "precious").unwrap();
    repository
}

fn names_in(directory: &Path) -> Vec<OsString> {
    let entries = fs::read_dir(directory).unwrap();
    let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    names
}

#[test]
fn repository_is_recognised_through_a_share_and_a_junction() {
    let repository = repository();
    let root = repository.path();
    let elsewhere = tempfile::tempdir().unwrap();
    let linked = elsewhere.path().join("linked");
    junction(root, &linked);
    let paths = [root.to_owned(), over_smb(root), linked];

    let names = ["new", r"packs\new", r"packs\pack"];
    let targets = paths
        .iter()
        .flat_map(|path| names.map(|name| path.join(name)));
    for target in targets {
        for of_repository in &paths {
            let result = TargetFile::open(&target, of_repository, Existing::Overwrite);
            let detail = "the target is inside the repository";
            assert!(
                matches!(&result, Err(Error::InvalidArgument { detail: it }) if *it == detail),
                "{target:?} for {of_repository:?}: {result:?}"
            );
        }
    }
    assert_eq!(names_in(root), ["packs"]);
    assert_eq!(names_in(&root.join("packs")), ["pack"]);
}

#[test]
fn links_are_refused_and_not_followed() {
    let repository = repository();
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name);
    fs::write(path("precious"), "precious").unwrap();
    fs::create_dir(path("directory")).unwrap();
    junction(&path("directory"), &path("junction"));
    link_to_directory(Path::new("directory"), &path("link to a directory"));
    link_to_file(Path::new("precious"), &path("link to a file"));
    link_to_file(Path::new("absent"), &path("link to nothing"));
    let before = names_in(directory.path());

    for name in [
        "junction",
        "link to a directory",
        "link to a file",
        "link to nothing",
    ] {
        let result = TargetFile::open(&path(name), repository.path(), Existing::Overwrite);
        assert!(
            matches!(&result, Err(Error::InvalidArgument { detail }) if *detail == "the target is a link"),
            "{name}: {result:?}"
        );
    }

    assert_eq!(names_in(directory.path()), before);
    assert_eq!(names_in(&path("directory")), [""; 0]);
    assert_eq!(fs::read(path("precious")).unwrap(), b"precious");
}

/// `C:name` would be created in the current directory of the drive, which nobody checked.
#[test]
fn name_of_a_stream_or_with_a_drive_is_refused() {
    let repository = repository();
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("old"), "precious").unwrap();
    let in_current_directory = "skugga-test-must-not-appear";
    let with_drive = format!("C:{in_current_directory}");

    for name in ["new:stream", "old:stream", "old::$DATA", &with_drive] {
        let path = format!(r"{}\{name}", directory.path().display());
        let result = TargetFile::open(Path::new(&path), repository.path(), Existing::Overwrite);
        assert!(
            matches!(result, Err(Error::InvalidArgument { .. })),
            "{path}: {result:?}"
        );
    }

    assert_eq!(names_in(directory.path()), ["old"]);
    assert_eq!(fs::read(directory.path().join("old")).unwrap(), b"precious");
    assert!(!Path::new(&with_drive).exists());
}

/// A share does not offer to flush a directory, so the name of a new file is not durable there.
#[test]
fn target_on_a_share_that_cannot_flush_directories_is_unchanged() {
    let repository = repository();
    let directory = tempfile::tempdir().unwrap();
    let share = over_smb(directory.path());
    fs::write(directory.path().join("old"), "precious").unwrap();

    for name in ["new", "old"] {
        let path = share.join(name);
        let mut target = TargetFile::open(&path, repository.path(), Existing::Overwrite).unwrap();
        let result = target.prepare(GEOMETRY);
        assert!(
            matches!(
                result,
                Err(Error::Target {
                    op: TargetOp::Flush,
                    ..
                })
            ),
            "{name}: {result:?}"
        );
    }

    assert_eq!(names_in(directory.path()), ["old"]);
    assert_eq!(fs::read(directory.path().join("old")).unwrap(), b"precious");
}

#[test]
fn prepared_target_is_sparse_and_locked() {
    let repository = repository();
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("old"), "precious").unwrap();

    for name in ["new", "old"] {
        let path = directory.path().join(name);
        let open = || TargetFile::open(&path, repository.path(), Existing::Overwrite);
        let mut target = open().unwrap();
        target.prepare(GEOMETRY).unwrap();

        let attributes = fs::metadata(&path).unwrap().file_attributes();
        assert_ne!(attributes & FILE_ATTRIBUTE_SPARSE_FILE, 0, "{name}");
        let second = open();
        assert!(
            matches!(&second, Err(Error::InvalidArgument { detail }) if *detail == "the target is in use"),
            "{name}: {second:?}"
        );
        target.flush().unwrap();
    }
}
