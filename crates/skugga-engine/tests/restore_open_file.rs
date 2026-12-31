//! A path to an open file is not accepted as a target of a restore (image-restore FR-08). The test
//! has its own file, as it asks for write access and `restore_target.rs` names devices (BR-07).

#![cfg(unix)]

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
#[path = "support/restored_image.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod restored_image;
#[path = "support/stored_backup.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod stored_backup;

use std::fs;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;

use skugga_engine::Error;
use skugga_engine::target_file::Existing;
use stored_backup::StoredBackup;
use tempfile::TempDir;

/// An open file keeps its own position and flags, such as to write only at the end.
#[test]
fn path_to_an_open_file_is_refused() {
    let backup = StoredBackup::new();
    let directory = TempDir::new().unwrap();
    let path = directory.path().join("log");
    fs::write(&path, "precious").unwrap();
    let file = File::options().append(true).open(&path).unwrap();
    let open_file = format!("/dev/fd/{}", file.as_raw_fd());

    let result = backup.restore(Path::new(&open_file), Existing::Overwrite);

    assert!(
        matches!(result, Err(Error::InvalidArgument { .. })),
        "{open_file}: {result:?}"
    );
    assert_eq!(fs::read(&path).unwrap(), b"precious");
}
