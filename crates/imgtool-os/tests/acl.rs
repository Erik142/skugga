//! Access control lists that a new file inherits (macOS).
#![cfg(target_os = "macos")]

use std::fs::{self, File};
use std::path::Path;
use std::process::Command;

fn run(program: &str, arguments: &[&str], path: &Path) -> String {
    let output = Command::new(program)
        .args(arguments)
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{program}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn grants_everyone(path: &Path) -> bool {
    run("/bin/ls", &["-lde"], path).contains("everyone")
}

#[test]
fn an_inherited_entry_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let entry = "everyone allow read,file_inherit,directory_inherit";
    run("/bin/chmod", &["+a", entry], dir.path());
    let (file, directory) = (dir.path().join("file"), dir.path().join("directory"));
    File::create(&file).unwrap();
    fs::create_dir(&directory).unwrap();

    for path in [&file, &directory] {
        assert!(grants_everyone(path), "the setup did not work");
        imgtool_os::remove_acl(&File::open(path).unwrap()).unwrap();
        assert!(!grants_everyone(path), "{}", path.display());
    }
}

#[test]
fn a_file_without_entries_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = File::create(dir.path().join("file")).unwrap();

    imgtool_os::remove_acl(&file).unwrap();
    imgtool_os::flush(&file).unwrap();
}
