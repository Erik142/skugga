//! Access control lists that a new file inherits (macOS). Elsewhere, removing them does nothing.

use std::fs::File;
#[cfg(target_os = "macos")]
use std::{fs, path::Path, process::Command};

#[cfg(target_os = "macos")]
fn run(program: &str, arguments: &[&str], path: &Path) -> String {
    let output = Command::new(program)
        .args(arguments)
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{program}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[cfg(target_os = "macos")]
fn grants_everyone(path: &Path) -> bool {
    run("/bin/ls", &["-lde"], path).contains("everyone")
}

#[cfg(target_os = "macos")]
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
        skugga_os::remove_acl(&File::open(path).unwrap()).unwrap();
        assert!(!grants_everyone(path), "{}", path.display());
    }
}

#[test]
fn a_file_without_entries_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = File::create(dir.path().join("file")).unwrap();

    skugga_os::remove_acl(&file).unwrap();
    skugga_os::flush(&file).unwrap();
}
