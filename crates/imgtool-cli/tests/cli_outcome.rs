//! The message and exit code when a result cannot be written or a backup is of a newer version
//! (image-backup BR-03, repository-maintenance FR-13).

#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../imgtool-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::process::Command;
use std::{fs, io};

use imgtool_format::header::{self, TRAILER_LEN};
use support::{Run, Workspace};

/// Runs a command whose standard output nobody reads.
fn unread(workspace: &Workspace, args: &[&str]) -> (Option<i32>, String) {
    let (reader, closed) = io::pipe().unwrap();
    drop(reader);
    let mut command = Command::new(env!("CARGO_BIN_EXE_imgtool"));
    command.args(args).stdout(closed);
    let output = command.arg("--repo").arg(workspace.repo()).output();
    let output = output.unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    (output.status.code(), stderr)
}

/// A repository with one backup, and the path of its manifest.
fn one_backup() -> (Workspace, String) {
    let workspace = Workspace::new();
    workspace
        .run([&"init", &"--chunk-size", &"65536"])
        .succeeded();
    let image = workspace.image("disk.img");
    let run = workspace.run([&"backup", &image]).succeeded();
    let backup = run.field("backup").to_owned();
    (workspace, backup)
}

#[test]
fn init_says_that_a_repository_it_cannot_report_exists() {
    let workspace = Workspace::new();

    let (code, stderr) = unread(&workspace, &["init"]);

    let expected = "error: the repository was created, but reporting it failed: ";
    assert!(stderr.starts_with(expected), "{stderr}");
    assert_eq!(code, Some(1));
    workspace.run([&"list"]).succeeded();
}

#[test]
fn damage_outranks_a_closed_pipe() {
    let (workspace, backup) = one_backup();
    let manifest = format!("manifests/{backup}.man");
    fs::write(workspace.repo().join(manifest), b"not a manifest").unwrap();

    for args in [&["list"][..], &["verify"], &["verify", "--retire-damaged"]] {
        let (code, stderr) = unread(&workspace, args);

        assert_eq!(code, Some(3), "{args:?}: {stderr}");
    }
}

#[test]
fn closed_pipe_fails_without_damage() {
    let (workspace, _) = one_backup();

    for args in [&["list"][..], &["verify"], &["prune", "--dry-run"]] {
        let (code, stderr) = unread(&workspace, args);

        assert_eq!(code, Some(1), "{args:?}: {stderr}");
        assert!(stderr.contains("writing the result failed"), "{stderr}");
    }
    let (code, stderr) = unread(&workspace, &["prune"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains("the repository was pruned"), "{stderr}");
}

/// Writes the next major version into the header of the manifest.
fn make_newer(workspace: &Workspace, backup: &str) {
    let path = workspace.repo().join(format!("manifests/{backup}.man"));
    let mut file = fs::read(&path).unwrap();
    file.truncate(file.len() - TRAILER_LEN);
    file[8] += 1;
    header::seal(&mut file);
    fs::write(path, file).unwrap();
}

#[test]
fn newer_backup_is_not_called_damaged() {
    let (workspace, backup) = one_backup();
    make_newer(&workspace, &backup);
    let prefix = &backup[..8];

    let runs: [Run; 2] = [
        workspace.run([&"forget", &prefix, &"--yes"]),
        workspace.run([&"verify", &prefix]),
    ];

    for run in runs {
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(run.stderr.contains("not supported"), "{run:?}");
        assert!(!run.stderr.contains("damaged"), "{run:?}");
    }
}
