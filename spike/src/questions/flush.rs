//! Q1 and Q2: flushing a directory.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use crate::report::{Facts, code, say};
use crate::win::{Flushed, flush_directory};
use crate::{place, vhdx};

/// Nested directories with a new name in the innermost, from the inner to the outer one.
fn nested(root: &Path) -> Result<Vec<(&'static str, PathBuf)>, String> {
    let middle = root.join("packs");
    let inner = middle.join("ab");
    say("nested directories", fs::create_dir_all(&inner))?;
    say("a new name", fs::write(inner.join("tmp"), "x"))?;
    say("rename", fs::rename(inner.join("tmp"), inner.join("pack")))?;
    Ok(vec![
        ("inner", inner),
        ("middle", middle),
        ("root", root.to_owned()),
    ])
}

/// Q1. PASS: FR-03 can be met on a local NTFS volume. Denied system directories are expected
/// (S6), and so is a refusal without write access.
pub fn on_ntfs(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    let mut all_done = true;
    let mut required = |facts: &mut Facts, name: &str, path: &Path| {
        let flushed = flush_directory(path, true);
        facts.note(name, flushed.text());
        all_done &= matches!(flushed, Flushed::Done);
    };
    for (name, path) in nested(directory)? {
        required(facts, name, &path);
    }
    facts.note("read_only_handle", flush_directory(directory, false).text());
    // Only opened and flushed. The user owns none of them.
    for (name, path) in [
        ("drive_root", r"C:\"),
        ("users", r"C:\Users"),
        ("program_files", r"C:\Program Files"),
        ("system32", r"C:\Windows\System32"),
        ("system_volume_information", r"C:\System Volume Information"),
    ] {
        facts.note(name, flush_directory(Path::new(path), true).text());
    }
    // Last, because it takes longest and can fail for reasons of its own.
    let volume = match vhdx::volume(directory, facts) {
        Ok(volume) => volume,
        Err(_) if all_done => return Ok("PASS_WITHOUT_VHDX".to_owned()),
        Err(_) => return Ok("FAIL".to_owned()),
    };
    required(facts, "vhdx_volume_root", &volume.mount);
    for (name, path) in nested(&volume.mount.join("repository"))? {
        required(facts, &format!("vhdx_{name}"), &path);
    }
    let verdict = if all_done { "PASS" } else { "FAIL" };
    Ok(verdict.to_owned())
}

/// Q2. PASS: offered. NOT_OFFERED: 1, 50 or 87, so FR-04 applies. OTHER_CODE: BR-02 has to
/// change, or every backup to such a share stops.
pub fn on_a_share(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    let share = place::share(place::SHARES[0], directory)?;
    let mut verdict = "PASS";
    for (name, path) in nested(&share)? {
        let flushed = flush_directory(&path, true);
        facts.note(name, flushed.text());
        let not_offered = matches!(&flushed, Flushed::Refused(error)
            if matches!(error.raw_os_error(), Some(1 | 50 | 87)));
        verdict = match flushed {
            Flushed::Done => verdict,
            _ if not_offered && verdict != "OTHER_CODE" => "NOT_OFFERED",
            _ => "OTHER_CODE",
        };
    }
    facts.note("read_only_handle", flush_directory(&share, false).text());
    let file = OpenOptions::new()
        .write(true)
        .open(share.join(r"packs\ab\pack"));
    facts.note("file", code(&file.and_then(|file| file.sync_all())));
    Ok(verdict.to_owned())
}
