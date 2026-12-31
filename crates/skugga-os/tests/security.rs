//! Files and folders for administrators only, and where Windows keeps the data of all users.
#![cfg(windows)]

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;
use std::{env, io};

use skugga_os::{AccessEntry, Rights};
use tempfile::TempDir;

const ADMINISTRATORS: &str = "S-1-5-32-544";
const SYSTEM: &str = "S-1-5-18";
/// `FILE_ALL_ACCESS`.
const FULL: u32 = 0x001F_01FF;

/// A folder for a test that gives files to Administrators, which needs administrator rights. The
/// test fails on every computer other than a runner of GitHub.
fn folder_on_a_runner() -> TempDir {
    let is = |name, value: &str| env::var(name).is_ok_and(|it| it == value);
    let hosted = is("GITHUB_ACTIONS", "true") && is("RUNNER_ENVIRONMENT", "github-hosted");
    assert!(hosted, "runs only on a GitHub-hosted runner");
    tempfile::tempdir().unwrap()
}

fn rights(path: &Path) -> Rights {
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    skugga_os::rights(&options.open(path).unwrap()).unwrap()
}

fn full_access_for_administrators() -> Option<Vec<AccessEntry>> {
    let allow = |who: &str| AccessEntry::Allow {
        who: who.to_owned(),
        mask: FULL,
    };
    Some(vec![allow(ADMINISTRATORS), allow(SYSTEM)])
}

fn is_taken<T>(result: io::Result<T>) -> bool {
    result.is_err_and(|error| error.kind() == ErrorKind::AlreadyExists)
}

#[test]
fn folder_for_administrators_belongs_to_them_and_passes_its_rights_on() {
    let parent = folder_on_a_runner();
    let folder = parent.path().join("folder");
    skugga_os::create_admin_folder(&folder).unwrap();
    assert_eq!(rights(&folder).owner, ADMINISTRATORS);
    assert_eq!(rights(&folder).entries, full_access_for_administrators());

    let inside = folder.join("file");
    File::create_new(&inside).unwrap();
    assert_eq!(rights(&inside).entries, full_access_for_administrators());

    assert!(is_taken(skugga_os::create_admin_folder(&folder)));
    assert!(inside.exists());
}

#[test]
fn file_for_administrators_belongs_to_them() {
    let parent = folder_on_a_runner();
    let file = parent.path().join("file");
    let mut opened = skugga_os::create_admin_file(&file).unwrap();
    opened.write_all(b"content").unwrap();
    drop(opened);
    assert_eq!(fs::read(&file).unwrap(), b"content");
    assert_eq!(rights(&file).owner, ADMINISTRATORS);
    assert_eq!(rights(&file).entries, full_access_for_administrators());

    assert!(is_taken(skugga_os::create_admin_file(&file)));
    assert_eq!(fs::read(&file).unwrap(), b"content");
}

/// The variable of the same name is set to another folder in a second process.
#[test]
fn program_data_does_not_come_from_the_environment() {
    const ANSWER: &str = "SKUGGA_TEST_ANSWER";
    let folder = skugga_os::program_data().unwrap();
    if let Some(answer) = env::var_os(ANSWER) {
        fs::write(answer, folder.to_str().unwrap()).unwrap();
        return;
    }
    assert!(folder.is_absolute() && folder.is_dir(), "{folder:?}");

    let other = tempfile::tempdir().unwrap();
    let answer = other.path().join("answer");
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", "program_data_does_not_come_from_the_environment"])
        .env("ProgramData", other.path())
        .env("ALLUSERSPROFILE", other.path())
        .env(ANSWER, &answer)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(answer).unwrap(),
        folder.to_str().unwrap()
    );
}

/// Windows may expand the path of the folder with the variable of the system drive. The answer is
/// then an error, and never a folder on another drive.
#[test]
fn program_data_is_never_on_another_drive_than_windows() {
    const ANSWER: &str = "SKUGGA_TEST_DRIVE_ANSWER";
    const UNAVAILABLE: &str = "unavailable";
    let folder = skugga_os::program_data();
    if let Some(answer) = env::var_os(ANSWER) {
        let folder = folder.map(|it| it.to_str().unwrap().to_owned());
        fs::write(answer, folder.unwrap_or(UNAVAILABLE.to_owned())).unwrap();
        return;
    }
    let folder = folder.unwrap();

    let other = tempfile::tempdir().unwrap();
    let answer = other.path().join("answer");
    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "program_data_is_never_on_another_drive_than_windows",
        ])
        .env("SystemDrive", "Q:")
        .env(ANSWER, &answer)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let answer = fs::read_to_string(answer).unwrap();
    println!("{answer}");
    assert!(
        answer == UNAVAILABLE || answer == folder.to_str().unwrap(),
        "{answer}"
    );
}
