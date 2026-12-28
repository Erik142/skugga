//! What `restore` does to the path it is given (image-restore). No test names a device.

use std::fs;
#[cfg(unix)]
use std::fs::Permissions;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use crate::e2e::{Disk, assert_code, back_up, beside, disk, files, repository};
use crate::links::{self, symlink};
use crate::support::Workspace;

fn backed_up() -> (Workspace, Disk, String) {
    let workspace = repository();
    let disk = disk(1, 0xDB);
    let id = back_up(&workspace, &disk.image);
    (workspace, disk, id)
}

#[cfg(unix)]
fn mode(path: &std::path::Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn restored_file_is_private_and_replaced_only_on_request() {
    let (workspace, disk, id) = backed_up();
    let target = beside(&workspace, "restored.img");

    workspace.run([&"restore", &id, &target]).succeeded();
    // On Windows, the directory decides who has access.
    #[cfg(unix)]
    assert_eq!(mode(&target), 0o600);
    fs::write(&target, "precious").unwrap();
    #[cfg(unix)]
    fs::set_permissions(&target, Permissions::from_mode(0o640)).unwrap();

    assert_code(&workspace.run([&"restore", &id, &target]), 2);
    assert_eq!(fs::read(&target).unwrap(), b"precious");
    let run = workspace.run([&"restore", &id, &target, &"--overwrite"]);

    run.succeeded();
    assert!(fs::read(&target).unwrap() == disk.restored);
    #[cfg(unix)]
    assert_eq!(mode(&target), 0o640);
}

#[test]
fn dangerous_targets_are_refused_and_left_alone() {
    let (workspace, _, id) = backed_up();
    let pack = files(&workspace, "packs").remove(0);
    let precious = workspace.file("precious", b"precious");
    let [link, hard, second, directory] =
        ["link", "hard", "second", "directory"].map(|name| beside(&workspace, name));
    symlink(&precious, &link).unwrap();
    fs::hard_link(&pack, &hard).unwrap();
    fs::hard_link(&precious, &second).unwrap();
    fs::create_dir(&directory).unwrap();
    let junction = links::junction(&directory, &beside(&workspace, "junction"));
    let inside = workspace.repo().join("new.img");
    let pack_bytes = fs::read(&pack).unwrap();
    let before = files(&workspace, "");

    let mut targets = vec![&link, &hard, &second, &directory, &inside, &pack];
    targets.extend(&junction);
    for target in targets {
        let run = workspace.run([&"restore", &id, target, &"--overwrite"]);
        assert_code(&run, 2);
        assert_eq!(run.stdout, "", "{target:?}");
    }

    assert_eq!(fs::read(&precious).unwrap(), b"precious");
    assert!(fs::read(&pack).unwrap() == pack_bytes);
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(files(&workspace, ""), before);
}
