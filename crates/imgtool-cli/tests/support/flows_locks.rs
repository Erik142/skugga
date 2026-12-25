//! What runs beside what (repository-maintenance BR-04). The test holds the locks that another
//! command would hold.

use std::ffi::OsStr;

use imgtool_repo::storage::{LocalStorage, LockHandle, LockMode, LockName, Storage};

use crate::e2e::{assert_code, back_up, beside, files, repository};
use crate::images::{Image, noise};
use crate::support::{CHUNK, Run, Workspace};

/// Exit codes while a backup runs, while something reads, and while files are deleted.
const CASES: [(&[&str], [i32; 3]); 9] = [
    (&["list"], [0, 0, 4]),
    (&["verify"], [0, 0, 4]),
    (&["verify", "--retire-damaged"], [4, 0, 4]),
    (&["forget", "BACKUP", "--yes"], [4, 4, 4]),
    // Beside a reader, prune only skips the sweep.
    (&["prune"], [4, 0, 4]),
    (&["prune", "--dry-run"], [4, 0, 4]),
    (&["rebuild-index"], [4, 0, 4]),
    (&["backup", "IMAGE"], [4, 0, 4]),
    // The directory is in use, which is reported before any lock.
    (&["init"], [2, 2, 2]),
];

const HELD: [&[(LockName, LockMode)]; 3] = [
    &[(LockName::Writer, LockMode::Exclusive)],
    &[(LockName::Readers, LockMode::Shared)],
    &[
        (LockName::Writer, LockMode::Exclusive),
        (LockName::Readers, LockMode::Exclusive),
    ],
];

fn hold(workspace: &Workspace, locks: &[(LockName, LockMode)]) -> Vec<Box<dyn LockHandle>> {
    let storage = LocalStorage::new(workspace.repo());
    let locks = locks.iter();
    let held = locks.map(|&(name, mode)| storage.lock(name, mode).unwrap().unwrap());
    held.collect()
}

/// Runs a command whose number of arguments is only known here.
fn run(workspace: &Workspace, args: &[&OsStr]) -> Run {
    match args {
        [a] => workspace.run([a]),
        [a, b] => workspace.run([a, b]),
        [a, b, c] => workspace.run([a, b, c]),
        _ => panic!("{args:?}"),
    }
}

/// Everything but the lock files, which taking a lock may create or write.
fn content(workspace: &Workspace) -> Vec<std::path::PathBuf> {
    let locks = workspace.repo().join("locks");
    let mut files = files(workspace, "");
    files.retain(|file| !file.starts_with(&locks));
    files
}

fn assert_outcome(run: &Run, code: i32) {
    assert_code(run, code);
    if code == 4 {
        assert_eq!(run.stdout, "", "{run:?}");
        assert!(run.stderr.contains("locked"), "{run:?}");
    }
}

#[test]
fn commands_respect_each_other() {
    for (command, codes) in CASES {
        for (locks, code) in HELD.into_iter().zip(codes) {
            run_while_held(command, locks, code);
        }
    }
}

/// On a new repository with one backup. A refused command must not have changed it.
fn run_while_held(command: &[&str], locks: &[(LockName, LockMode)], code: i32) {
    let workspace = repository();
    let id = back_up(&workspace, &Image::new(&[noise(1, CHUNK)]).bytes);
    let image = beside(&workspace, "disk.img");
    let args = command.iter().map(|&arg| match arg {
        "BACKUP" => OsStr::new(&id),
        "IMAGE" => image.as_os_str(),
        other => OsStr::new(other),
    });
    let args: Vec<_> = args.collect();
    let before = content(&workspace);
    let _held = hold(&workspace, locks);

    let outcome = run(&workspace, &args);

    assert_outcome(&outcome, code);
    if code != 0 {
        assert_eq!(content(&workspace), before, "{command:?}: {outcome:?}");
    }
}

/// Restore reads, so only deleting stops it.
#[cfg(unix)]
#[test]
fn restore_runs_beside_everything_but_deleting() {
    for (locks, code) in HELD.into_iter().zip([0, 0, 4]) {
        let workspace = repository();
        let id = back_up(&workspace, &Image::new(&[noise(1, CHUNK)]).bytes);
        let target = beside(&workspace, "restored.img");
        let _held = hold(&workspace, locks);

        let outcome = workspace.run([&"restore", &id, &target]);

        assert_outcome(&outcome, code);
        assert_eq!(target.exists(), code == 0, "{outcome:?}");
    }
}
