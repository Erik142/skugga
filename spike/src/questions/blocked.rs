//! Q7: rename and delete while another process has the file open, and a full volume.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::Path;

use crate::holder::Holder;
use crate::place::{self, SHARES};
use crate::report::{Facts, code, error_code, say};
use crate::vhdx;

const MIB: usize = 1 << 20;

/// PASS: without delete sharing the codes are 5, 32 or 33, with it nothing is blocked, and a full
/// volume gives `StorageFull`. OTHER_CODE: FR-01 or BR-04 has to change. NOT_STORAGE_FULL: T-67
/// has to map the error. FULL_UNKNOWN: there was no volume to fill.
pub fn rename_delete_and_full(directory: &Path, facts: &mut Facts) -> Result<String, String> {
    let share = place::share(SHARES[0], directory)?;
    let mut as_expected = true;
    // Where the other process has it open, and where this one renames or deletes it.
    for (name, held, own) in [
        ("ntfs", directory, directory),
        ("smb", &share, &share),
        ("smb_held_by_server", directory, &share),
    ] {
        for share_mode in ["0", "1", "3", "7"] {
            as_expected &= while_held((name, share_mode), held, own, facts)?;
        }
    }
    let codes = if as_expected { "PASS" } else { "OTHER_CODE" };
    Ok(match fill_volume(directory, facts) {
        Ok(true) => codes.to_owned(),
        Ok(false) => format!("{codes}+NOT_STORAGE_FULL"),
        Err(error) => {
            facts.note("full", format!("[{error}]"));
            format!("{codes}+FULL_UNKNOWN")
        }
    })
}

/// The bits of the share mode are read 1, write 2 and delete 4. Returns whether the codes are
/// those that the plan expects.
fn while_held(
    (name, share_mode): (&str, &str),
    held: &Path,
    own: &Path,
    facts: &mut Facts,
) -> Result<bool, String> {
    let mut as_expected = true;
    for (operation, run) in OPERATIONS {
        let file = format!("{name}-{share_mode}-{operation}");
        say("file", fs::write(held.join(&file), "x"))?;
        let holder = Holder::expect(share_mode, &held.join(&file), "opened")?;
        let result = run(&own.join(&file));
        drop(holder);
        facts.note(
            &format!("{name}_share{share_mode}_{operation}"),
            code(&result),
        );
        let blocked = |error: io::Error| matches!(error.raw_os_error(), Some(5 | 32 | 33));
        as_expected &= match share_mode {
            "7" => result.is_ok(),
            _ => result.is_err_and(blocked),
        };
    }
    Ok(as_expected)
}

type Operation = fn(&Path) -> io::Result<()>;
const OPERATIONS: [(&str, Operation); 2] = [
    ("rename", |path| {
        fs::rename(path, path.with_extension("renamed"))
    }),
    ("remove", |path| fs::remove_file(path)),
];

/// Fills a volume of 64 MiB, once directly and once through a share.
fn fill_volume(directory: &Path, facts: &mut Facts) -> Result<bool, String> {
    let volume = vhdx::volume(directory, facts)?;
    let data = volume.mount.join("data");
    say("directory on the volume", fs::create_dir(&data))?;
    let direct = fill(&data.join("file"), "full_ntfs", facts);
    say("making room", fs::remove_file(data.join("file")))?;
    let share = place::share(SHARES[1], &data)?;
    let shared = fill(&share.join("file"), "full_smb", facts);
    Ok(direct && shared)
}

/// Writes at most 128 MiB. Returns whether the first error says that the storage is full.
fn fill(path: &Path, name: &str, facts: &mut Facts) -> bool {
    let block = vec![0x5a_u8; MIB];
    let mut written = 0;
    let result = File::create(path).and_then(|mut file| {
        while written < 128 {
            file.write_all(&block)?;
            written += 1;
        }
        // The client may keep what it was given until now.
        file.sync_all()
    });
    let text = match &result {
        Ok(()) => "NO_ERROR".to_owned(),
        Err(error) => error_code(error),
    };
    facts.note(name, format!("{text}@{written}MiB"));
    result.is_err_and(|error| error.kind() == ErrorKind::StorageFull)
}
