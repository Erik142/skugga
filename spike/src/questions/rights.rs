//! Q5: folders and files that only administrators can write.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_DATA,
    FILE_WRITE_DATA, WRITE_DAC, WRITE_OWNER,
};

use super::cleanup;
use crate::os::security::{Descriptor, Limited, create_file, create_folder, give, rights_of};
use crate::os::volume::program_data;
use crate::report::{done, error_text, outcome, say};
use crate::runner::Runner;

/// Owner Administrators; full access for Administrators and SYSTEM; nothing is inherited. What is
/// made in the folder gets the same access.
const FOLDER: &str = "O:BAG:BAD:P(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)";
const FILE: &str = "O:BAG:BAD:P(A;;FA;;;BA)(A;;FA;;;SY)";

/// Each folder has a file with this name.
const NAME: &str = "ledger.txt";

pub fn ask(runner: &Runner) -> Result<(), String> {
    let program_data = say("%ProgramData%", program_data())?;
    println!(
        "Q5 | known folder | {} | variable {:?}",
        program_data.display(),
        std::env::var("ProgramData")
    );
    print_rights(&program_data);
    let root = runner.rights(&program_data);
    // Fails if it exists, so all in it is made by the probe.
    say("the folder for Q5", fs::create_dir(&root))?;
    let asked = all(&root);
    asked.and(cleanup(runner))
}

fn all(root: &Path) -> Result<(), String> {
    let folder_rights = say("rights of a folder", Descriptor::parse(FOLDER))?;
    let file_rights = say("rights of a file", Descriptor::parse(FILE))?;
    let limited = say("a user without administrator rights", Limited::new())?;

    // The comparison: if others are refused here too, the refusals below prove nothing.
    let plain = root.join("plain");
    say("plain folder", fs::create_dir(&plain))?;
    say("plain file", fill(File::create_new(plain.join(NAME))))?;
    examine("made without rights", &plain, &limited);

    let made = root.join("made");
    print_step(
        "CreateDirectoryW with rights",
        &create_folder(&made, &folder_rights),
    );
    print_step(
        "CreateFileW with rights",
        &fill(create_file(&made.join(NAME), &file_rights)),
    );
    print_step(
        "a file that inherits",
        &fill(File::create_new(made.join("inherits.txt"))),
    );
    print_rights(&made.join("inherits.txt"));
    examine("made with rights", &made, &limited);

    let given = root.join("given");
    say("folder to give away", fs::create_dir(&given))?;
    say(
        "file to give away",
        fill(File::create_new(given.join(NAME))),
    )?;
    print_step(
        "SetNamedSecurityInfoW on the folder",
        &give(&given, &folder_rights),
    );
    print_step(
        "SetNamedSecurityInfoW on the file",
        &give(&given.join(NAME), &file_rights),
    );
    examine("given afterwards", &given, &limited);
    Ok(())
}

fn fill(file: io::Result<File>) -> io::Result<()> {
    file?.write_all(b"probe\r\n")
}

fn print_step(what: &str, result: &io::Result<()>) {
    println!("ANSWER Q5 | {what} | {}", done(result));
}

fn print_rights(path: &Path) {
    println!(
        "Q5 | {} | owner and access list | {}",
        path.display(),
        outcome(&rights_of(path))
    );
}

/// Tries to change a folder and its file, as this user and without administrator rights.
fn examine(name: &str, folder: &Path, limited: &Limited) {
    print_rights(folder);
    print_rights(&folder.join(NAME));
    for (user, attempts) in [
        (
            "administrator",
            Ok(attempts(folder, "by-administrator.txt")),
        ),
        ("others", limited.run(|| attempts(folder, "by-others.txt"))),
    ] {
        let attempts = match attempts {
            Ok(attempts) => attempts,
            Err(error) => {
                println!(
                    "ANSWER Q5 | {name} | {user} | cannot be tried: {}",
                    error_text(&error)
                );
                continue;
            }
        };
        let denied = Some(ERROR_ACCESS_DENIED.cast_signed());
        let refused = attempts.iter().filter(|(_, result)| {
            result
                .as_ref()
                .is_err_and(|error| error.raw_os_error() == denied)
        });
        let (refused, all) = (refused.count(), attempts.len());
        println!("ANSWER Q5 | {name} | {user} | {refused} of {all} attempts refused with error 5");
        for (what, result) in attempts {
            println!("Q5 | {name} | {user} | {what} | {}", done(&result));
        }
    }
}

/// Opening with a right shows that it is granted. Nothing is done with it, except for the new file.
fn attempts(folder: &Path, new_file: &str) -> Vec<(&'static str, io::Result<()>)> {
    let file = folder.join(NAME);
    let open = |path: &Path, right: u32| {
        // The flag is needed to open a folder.
        let mut options = OpenOptions::new();
        options
            .access_mode(right)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        options.open(path).map(drop)
    };
    vec![
        ("file: read", open(&file, FILE_READ_DATA)),
        ("file: write", open(&file, FILE_WRITE_DATA)),
        ("file: delete", open(&file, DELETE)),
        ("file: change rights", open(&file, WRITE_DAC)),
        ("file: take ownership", open(&file, WRITE_OWNER)),
        ("folder: add a file", open(folder, FILE_ADD_FILE)),
        (
            "folder: delete what is in it",
            open(folder, FILE_DELETE_CHILD),
        ),
        ("folder: delete or rename", open(folder, DELETE)),
        ("folder: change rights", open(folder, WRITE_DAC)),
        ("folder: take ownership", open(folder, WRITE_OWNER)),
        (
            "folder: make a file",
            File::create_new(folder.join(new_file)).map(drop),
        ),
    ]
}
