//! Q1, Q2 and Q4 for a blank image and for a differencing one.

use std::fs;
use std::path::{Path, PathBuf};

use super::cleanup;
use super::inspect::{Disk, existing, inspect, print_identity};
use crate::os::virtual_disk::{Mode, Question, VirtualDisk};
use crate::os::volume::program_data;
use crate::os::{Access, open};
use crate::programs::{Query, Request};
use crate::report::{done, outcome, print_output, say};
use crate::runner::{Image, Runner};

pub fn ask(runner: &Runner) -> Result<(), String> {
    let directory = runner.images(&say("%ProgramData%", program_data())?);
    // Fails if it exists, so all in it is made by the probe.
    say("the folder for images", fs::create_dir(&directory))?;
    let asked = both(runner, &directory);
    asked.and(cleanup(runner))
}

fn both(runner: &Runner, directory: &Path) -> Result<(), String> {
    let (base, child) = (Image::base(directory)?, Image::child(directory)?);
    runner.diskpart(Request::Create(&base))?;
    // The other image is asked about even if this one gave no answer.
    let blank = attached(runner, &base, "blank image");
    runner.diskpart(Request::CreateChild {
        child: &child,
        parent: &base,
    })?;
    blank.and(attached(runner, &child, "differencing image"))
}

/// Attaches an image, asks about its disk, and detaches it.
fn attached(runner: &Runner, image: &Image, name: &str) -> Result<(), String> {
    let identity = print_identity("Q2", image.path());
    let before = existing();
    runner.diskpart(Request::Attach(image))?;
    let mut new = existing();
    new.retain(|number| !before.contains(number));
    println!("Q1 | {name} | new disks after attaching | - | {new:?}");
    print_output("INFO | list vdisk", &runner.diskpart(Request::List));
    print_output("INFO | Get-Disk", &runner.powershell(Query::Disks));
    image_file(image.path(), name);
    for number in &new {
        let backing = inspect(Disk {
            number: *number,
            name,
            is_own: true,
        });
        compare_backing(name, &backing, identity.as_deref());
    }
    runner.diskpart(Request::Detach(image))?;
    match new[..] {
        [_] => Ok(()),
        _ => Err(format!("{name}: one new disk was expected, not {new:?}")),
    }
}

/// What the image itself says while it is attached.
fn image_file(image: &Path, name: &str) {
    // Whether its content could be read too, for example for a checksum.
    let readable = open(image, Access::ReadData);
    println!(
        "Q2 | {name} | open the attached file | access ReadData | {}",
        done(&readable)
    );
    for mode in [Mode::ReadOnlyDepth, Mode::InfoOnly] {
        let disk = VirtualDisk::open(image, mode);
        println!("Q2 | {name} | OpenVirtualDisk | {mode:?} | {}", done(&disk));
        let Ok(disk) = disk else { continue };
        println!(
            "Q2 | {name} | physical path | {mode:?} | {}",
            outcome(&disk.physical_path())
        );
        for question in [
            Question::Subtype,
            Question::ParentLocation,
            Question::ParentIdentifier,
            Question::Identifier,
            Question::DiskId,
            Question::IsLoaded,
        ] {
            println!(
                "ANSWER Q2 | {name} | {question:?} | {mode:?} | {}",
                outcome(&disk.ask(question))
            );
        }
    }
}

/// `expected` is the identity of the file before it was attached.
fn compare_backing(name: &str, backing: &[PathBuf], expected: Option<&str>) {
    println!(
        "ANSWER Q2 | {name} | {} different backing files",
        backing.len()
    );
    for file in backing {
        let is_same = expected.is_some() && print_identity("Q2", file).as_deref() == expected;
        println!(
            "ANSWER Q2 | {name} | {} | is the attached image: {is_same}",
            file.display()
        );
    }
}
