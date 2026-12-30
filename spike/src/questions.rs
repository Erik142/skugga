//! What is asked, in three steps, and the removal of all that they made.

pub mod images;
pub mod inspect;
pub mod machine;
pub mod rights;

use std::fs;
use std::io;
use std::path::Path;

use crate::os::volume::program_data;
use crate::programs::Request;
use crate::report::{done, print_output, say};
use crate::runner::{Image, Runner};

/// Detaches and deletes what this run made, also after a crash. Does nothing twice.
pub fn cleanup(runner: &Runner) -> Result<(), String> {
    let program_data = say("%ProgramData%", program_data())?;
    let images = runner.images(&program_data);
    if images.exists() {
        // The child first, because it uses the other one.
        for image in [Image::child(&images)?, Image::base(&images)?] {
            detach_and_delete(runner, &image)?;
        }
        print_output("CLEANUP | list vdisk", &runner.diskpart(Request::List));
    }
    remove_folder(&images)?;
    remove_folder(&runner.rights(&program_data))
}

fn detach_and_delete(runner: &Runner, image: &Image) -> Result<(), String> {
    if !image.path().exists() {
        return Ok(());
    }
    // Fails if it is not attached. If it still is, it cannot be deleted.
    let detached = runner.diskpart(Request::Detach(image));
    let deleted = fs::remove_file(image.path());
    let name = image.path().display();
    println!(
        "CLEANUP | {name} | deleted {:?} | detached {detached:?}",
        deleted.is_ok()
    );
    say("deleting an image", deleted)
}

/// The name holds the number of this run, so it is a folder of the probe.
fn remove_folder(folder: &Path) -> Result<(), String> {
    let removed = match fs::remove_dir_all(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result,
    };
    println!("CLEANUP | {} | {}", folder.display(), done(&removed));
    say("removing a folder", removed)
}
