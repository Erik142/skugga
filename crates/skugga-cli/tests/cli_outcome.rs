//! The message and exit code when a result cannot be written or a backup is of a newer version
//! (image-backup BR-03, repository-maintenance FR-13).

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::io::Write;
use std::process::Command;
use std::time::Duration;
use std::{fs, io, thread};

use skugga_format::header::{self, TRAILER_LEN};
use support::{Run, Workspace};

/// Runs a command whose standard output nobody reads.
fn unread(workspace: &Workspace, args: &[&str]) -> (Option<i32>, String) {
    let (reader, mut closed) = io::pipe().unwrap();
    drop(reader);
    // Another test's child can have inherited the reader, and keeps it until it starts its
    // program.
    while closed.write_all(&[0]).is_ok() {
        thread::sleep(Duration::from_millis(1));
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_skugga"));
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

/// Runs a command while nothing can be published in `tombstones/`.
#[cfg(unix)]
fn without_tombstones(workspace: &Workspace, args: &[&str]) -> Run {
    use std::os::unix::fs::PermissionsExt;

    let directory = workspace.repo().join("tombstones");
    fs::create_dir_all(&directory).unwrap();
    let mode = |mode| fs::set_permissions(&directory, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    let run = match args {
        [command] => workspace.run([command]),
        [command, flag] => workspace.run([command, flag]),
        _ => unreachable!(),
    };
    mode(0o700);
    run
}

/// The only pack with data of the only backup.
#[cfg(unix)]
fn largest_pack(workspace: &Workspace) -> std::path::PathBuf {
    let directories = fs::read_dir(workspace.repo().join("packs")).unwrap();
    let packs = directories.flat_map(|it| fs::read_dir(it.unwrap().path()).unwrap());
    let packs = packs.map(|it| it.unwrap().path());
    packs
        .max_by_key(|it| fs::metadata(it).unwrap().len())
        .unwrap()
}

#[cfg(unix)]
#[test]
fn late_failure_does_not_hide_damage() {
    let (workspace, backup) = one_backup();
    let pack = largest_pack(&workspace);
    let mut bytes = fs::read(&pack).unwrap();
    bytes[1000] ^= 1;
    fs::write(&pack, bytes).unwrap();

    let run = without_tombstones(&workspace, &["verify", "--retire-damaged"]);

    assert_eq!(run.code, Some(3), "{run:?}");
    let affected = format!("affected backup: {backup}");
    assert!(run.stdout.contains(&affected), "{run:?}");
    assert!(run.stderr.contains("Publish failed"), "{run:?}");
}

#[cfg(unix)]
#[test]
fn late_failure_of_prune_says_what_was_deleted() {
    use std::time::{Duration, SystemTime};

    let (workspace, first) = one_backup();
    let other = images::Image::new(&[images::noise(2, 3 * support::CHUNK)]).bytes;
    let other = workspace.file("other.img", &other);
    workspace.run([&"backup", &other]).succeeded();
    workspace.run([&"forget", &first, &"--yes"]).succeeded();
    workspace.run([&"prune"]).succeeded();
    let long_ago = SystemTime::now() - Duration::from_secs(73 * 3600);
    for file in fs::read_dir(workspace.repo().join("tombstones")).unwrap() {
        let file = fs::File::options().write(true).open(file.unwrap().path());
        file.unwrap().set_modified(long_ago).unwrap();
    }
    // A leftover pack, which needs a new tombstone after the sweep.
    let leftover = workspace.repo().join("packs/00");
    fs::create_dir_all(&leftover).unwrap();
    fs::write(leftover.join(format!("{}.pack", "00".repeat(16))), b"x").unwrap();

    let run = without_tombstones(&workspace, &["prune"]);

    assert_eq!(run.code, Some(1), "{run:?}");
    assert!(run.stdout.contains("deleted packs: 1"), "{run:?}");
    assert!(run.stderr.contains("Publish failed"), "{run:?}");
}

/// A partial copy can lose `manifests/`, which looks like a repository without backups.
#[test]
fn missing_manifest_directory_is_not_a_clean_result() {
    let (workspace, _) = one_backup();
    fs::remove_dir_all(workspace.repo().join("manifests")).unwrap();

    for command in ["list", "verify"] {
        let run = workspace.run([&command]);

        assert_eq!(run.code, Some(3), "{run:?}");
        assert!(run.stderr.contains("manifests/ is missing"), "{run:?}");
    }
}

#[test]
fn repository_without_any_backup_yet_is_clean() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();

    workspace.run([&"list"]).succeeded();
    workspace.run([&"verify"]).succeeded();
}
