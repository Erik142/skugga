//! The arguments of `backup` and `restore` for a disk of this computer (vss-backup and disk-restore,
//! inputs). No test here reads a disk or can write one.

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use support::Workspace;

/// Larger than the number of any disk.
const NO_DISK: &str = "4294967295";

#[test]
fn image_and_disk_have_their_own_options() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    workspace.run([&"init"]).succeeded();

    let refused = [
        workspace.run([&"backup"]),
        workspace.run([&"backup", &image, &"--disk", &NO_DISK]),
        workspace.run([&"backup", &"--disk", &NO_DISK, &"--sector-size", &"512"]),
        workspace.run([&"backup", &image, &"--exclude", &"1"]),
        workspace.run([&"backup", &"--exclude", &"1"]),
        workspace.run([&"backup", &"--disk", &"disk.img"]),
        workspace.run([&"backup", &"--disk", &"-1"]),
        workspace.run([&"backup", &"--disk", &NO_DISK, &"--exclude", &"1,b"]),
    ];

    for run in refused {
        assert_eq!(run.code, Some(2), "{run:?}");
        assert!(run.stderr.starts_with("error: "), "{run:?}");
        assert_eq!(run.stdout, "", "{run:?}");
    }
    let list = workspace.run([&"list"]).succeeded();
    assert_eq!(list.stdout, "");
}

/// Both ways to write several numbers are accepted, so the failure comes later.
#[test]
fn disk_that_cannot_be_backed_up_is_named() {
    let workspace = Workspace::new();
    workspace.run([&"init"]).succeeded();

    let run = workspace.run([
        &"backup",
        &"--disk",
        &NO_DISK,
        &"--exclude",
        &"1,2",
        &"--exclude",
        &"3",
    ]);

    let start = format!("error: cannot back up disk {NO_DISK} into ");
    assert!(run.stderr.starts_with(&start), "{run:?}");
    let (code, cause) = if cfg!(windows) {
        (2, "there is no disk with this number")
    } else {
        (1, "not supported by this version: ")
    };
    assert_eq!(run.code, Some(code), "{run:?}");
    assert!(run.stderr.contains(cause), "{run:?}");
}

#[test]
fn restore_needs_either_a_file_or_a_disk() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    workspace.run([&"init"]).succeeded();
    let backup = workspace.run([&"backup", &image]).succeeded();
    let id = backup.field("backup");
    let target = workspace.repo().with_file_name("restored.img");

    let (missing, conflict) = ("arguments were not provided", "cannot be used with");
    let refused = [
        (workspace.run([&"restore", &id]), missing),
        (
            workspace.run([&"restore", &id, &target, &"--disk", &NO_DISK]),
            conflict,
        ),
        (
            workspace.run([&"restore", &id, &target, &"--read-back"]),
            conflict,
        ),
        (workspace.run([&"restore", &id, &"--read-back"]), missing),
        (
            workspace.run([&"restore", &id, &"--disk", &"disk.img"]),
            "invalid value 'disk.img'",
        ),
        (
            workspace.run([&"restore", &id, &"--disk", &"-1"]),
            "unexpected argument '-1'",
        ),
    ];

    // The order in which they have to be given.
    let usage = " <BACKUP> <TARGET|--disk <NUMBER>>\n";
    assert!(refused[0].0.stderr.contains(usage), "{refused:?}");
    for (run, cause) in refused {
        assert_eq!(run.code, Some(2), "{run:?}");
        assert!(run.stderr.starts_with("error: "), "{run:?}");
        assert!(run.stderr.contains(cause), "{run:?}");
        assert_eq!(run.stdout, "", "{run:?}");
    }
    assert!(!target.exists());
}

/// Without `--overwrite`, so that no disk could be written whatever the number.
#[test]
fn disk_that_cannot_be_restored_to_is_named() {
    let workspace = Workspace::new();
    let image = workspace.image("disk.img");
    workspace.run([&"init"]).succeeded();
    let backup = workspace.run([&"backup", &image]).succeeded();
    let id = backup.field("backup");

    let run = workspace.run([&"restore", &id, &"--disk", &NO_DISK, &"--read-back"]);

    let start = format!("error: cannot restore backup {id} from ");
    assert!(run.stderr.starts_with(&start), "{run:?}");
    assert!(run.stderr.contains(&format!(" to disk {NO_DISK}: ")));
    let (code, cause) = if cfg!(windows) {
        (2, "does not exist")
    } else {
        (1, "not supported by this version: ")
    };
    assert_eq!(run.code, Some(code), "{run:?}");
    assert!(run.stderr.contains(cause), "{run:?}");
    assert_eq!(run.stdout, "", "{run:?}");
}

/// There is none that selects another provider of snapshots.
#[test]
fn backup_has_no_other_options() {
    let workspace = Workspace::new();
    let help = workspace.run([&"backup", &"--help"]).succeeded();
    let options = help.stdout.lines().filter_map(|line| {
        let line = line.trim_start();
        let start = line.find("--")?;
        // After a short form, as in `-h, --help`.
        let is_option = line.starts_with('-') && start <= 4;
        is_option.then(|| line[start..].split(' ').next().unwrap())
    });
    let mut options: Vec<_> = options.collect();
    options.sort_unstable();
    let expected = [
        "--disk",
        "--exclude",
        "--help",
        "--label",
        "--repo",
        "--sector-size",
    ];
    assert_eq!(options, expected, "{}", help.stdout);
}

#[cfg(not(windows))]
#[test]
fn disks_of_other_systems_are_not_listed() {
    let program = env!("CARGO_BIN_EXE_skugga");
    let output = std::process::Command::new(program).arg("disks").output();
    let output = output.unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let expected = "error: cannot list the disks: not supported by this version: ";
    assert!(output.stderr.starts_with(expected.as_bytes()), "{output:?}");
}
