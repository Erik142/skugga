//! Q9: a disk image from start to end, and the three kinds of links to directories.

use std::fs;
use std::os::windows::fs::symlink_dir;
use std::path::Path;

use crate::programs::powershell;
use crate::report::{Facts, code, error_code, outcome, say};
use crate::vhdx;

/// PASS: each step works with a script of its own, and links, junctions and mount points do not
/// look like directories, so `is_directory` in `storage/local.rs` refuses them (FR-06).
/// PASS_SINGLE_SCRIPT: the image works only with all steps in one script.
pub fn disk_and_links(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    let target = directory.join("target");
    say("directory", fs::create_dir(&target))?;
    let link = directory.join("symlink");
    facts.note("symlink", code(&symlink_dir(&target, &link)));
    let junction = directory.join("junction");
    let script = format!(
        "New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
        junction.display(),
        target.display()
    );
    facts.note("junction", outcome(&powershell(&script)));
    let mut refused = looks_like_a_link(&link, "symlink", facts);
    refused &= looks_like_a_link(&junction, "junction", facts);

    let Ok(volume) = vhdx::volume(directory, facts) else {
        return Ok("FAIL_VOLUME".to_owned());
    };
    refused &= looks_like_a_link(&volume.mount, "mount_point", facts);
    let file = volume.mount.join("file");
    facts.note("write", code(&fs::write(&file, "x")));
    let detached = volume.detach();
    facts.note("detach", outcome(&detached));
    facts.note("read_after_detach", code(&fs::read(&file)));
    // Refused while the image is attached.
    let deleted = fs::remove_file(&volume.image);
    facts.note("delete_image", code(&deleted));

    let in_steps = volume.image.ends_with("steps.vhdx");
    Ok(
        match (detached.is_ok() && deleted.is_ok(), refused, in_steps) {
            (false, ..) => "FAIL_DETACH",
            (_, false, _) => "FAIL_LINKS",
            (_, _, false) => "PASS_SINGLE_SCRIPT",
            _ => "PASS",
        }
        .to_owned(),
    )
}

/// Whether `symlink_metadata` tells it from a directory.
fn looks_like_a_link(path: &Path, name: &str, facts: &mut Facts) -> bool {
    let metadata = fs::symlink_metadata(path);
    let text = match &metadata {
        Ok(it) => format!("is_dir:{},is_symlink:{}", it.is_dir(), it.is_symlink()),
        Err(error) => error_code(error),
    };
    facts.note(&format!("{name}_metadata"), text);
    metadata.is_ok_and(|it| !it.is_dir())
}
