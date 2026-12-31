//! Finds the disks that Windows runs from (BR-02). What cannot be found is unknown, which
//! protects every disk.

use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use skugga_os::BackingImage;

use crate::collect::Deadline;
use crate::facts::{Answer, Places};

/// How many disks may lie inside each other. Windows itself allows fewer, so only a wrong answer
/// leads to more.
const LEVELS: usize = 8;

/// What is asked about the computer. A test answers it without one. Files and volumes have the
/// names that Windows uses for them, which [`VolumeName`] understands.
pub(crate) trait Computer: Send + Sync + 'static {
    /// The folder of the running Windows.
    fn windows_folder(&self) -> io::Result<String>;
    /// The boot or EFI partition that Windows was started from.
    fn system_partition(&self) -> io::Result<String>;
    /// Empty only if Windows uses none.
    fn page_files(&self) -> io::Result<Vec<String>>;
    /// The numbers of the disks that hold a part of the volume.
    fn disks_of(&self, volume: &VolumeName) -> io::Result<Vec<u32>>;
    /// The files with the content of a disk. Empty if it is no virtual disk.
    fn backing_images(&self, disk: u32) -> io::Result<Vec<BackingImage>>;
}

/// How to reach the volume of a file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum VolumeName {
    /// The path of the volume itself, without a backslash at the end, which would mean its root
    /// folder.
    Device(String),
    /// A path that starts with a drive letter. Windows has to say on which volume it is.
    Below(String),
}

/// Where this computer has what Windows runs from. Repository and source are not looked for.
#[cfg(windows)]
pub fn system_places() -> Places {
    let others = Err(crate::NoAnswer::Missing);
    find(crate::windows::ThisComputer, others, &Deadline::start())
}

/// `others` are the disks of the repository and of the source.
pub(crate) fn find<C: Computer>(
    computer: C,
    others: Answer<Vec<u32>>,
    deadline: &Deadline,
) -> Places {
    let computer = Arc::new(computer);
    let windows = |computer: &C| disks_below(computer, &[computer.windows_folder()?]);
    let boot = |computer: &C| disks_below(computer, &[computer.system_partition()?]);
    let page_files = |computer: &C| disks_below(computer, &computer.page_files()?);
    Places {
        windows: deadline.query(&computer, windows),
        boot: deadline.query(&computer, boot),
        page_files: deadline.query(&computer, page_files),
        repository: others.clone(),
        source: others,
    }
}

/// The disks of the volumes with these files. If such a disk is a virtual one, also the disks
/// that hold its files, down to those that are not virtual.
fn disks_below<C: Computer>(computer: &C, files: &[String]) -> io::Result<Vec<u32>> {
    let mut found = BTreeSet::new();
    let mut level = disks_with(computer, files)?;
    for _ in 0..LEVELS {
        found.extend(&level);
        level = disks_with(computer, &files_of(computer, &level)?)?;
        if level.is_empty() {
            return Ok(found.into_iter().collect());
        }
    }
    Err(io::Error::other("too many disks inside each other"))
}

/// Empty only if there are no files.
fn disks_with<C: Computer>(computer: &C, files: &[String]) -> io::Result<BTreeSet<u32>> {
    let mut found = BTreeSet::new();
    for file in files {
        let volume = VolumeName::of(file).ok_or(io::ErrorKind::InvalidData)?;
        let disks = computer.disks_of(&volume)?;
        if disks.is_empty() {
            return Err(io::Error::other("a volume that is on no disk"));
        }
        found.extend(disks);
    }
    Ok(found)
}

/// The files with the content of the virtual ones of these disks.
fn files_of<C: Computer>(computer: &C, disks: &BTreeSet<u32>) -> io::Result<Vec<String>> {
    let mut files = Vec::new();
    for disk in disks {
        for image in computer.backing_images(*disk)? {
            let path = image.path.into_os_string().into_string();
            files.push(path.map_err(|_| io::ErrorKind::InvalidData)?);
        }
    }
    Ok(files)
}

impl VolumeName {
    /// Returns `None` for every form that is not known, such as a path relative to the current
    /// folder, or one on a server. A path that starts with a volume must stay on it, as those that
    /// Windows names do.
    fn of(name: &str) -> Option<Self> {
        // What Windows itself uses. There may be no letter for the volume.
        if let Some(rest) = name.strip_prefix(r"\Device\") {
            let device = first_part(rest)?;
            return Some(Self::Device(format!(r"\\?\GLOBALROOT\Device\{device}")));
        }
        if let Some(rest) = name.strip_prefix(r"\\?\")
            && rest.starts_with("Volume{")
        {
            let volume = first_part(rest)?;
            return Some(Self::Device(format!(r"\\?\{volume}")));
        }
        let path = name.strip_prefix(r"\??\").unwrap_or(name);
        match path.as_bytes() {
            [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => {
                Some(Self::Below(path.to_owned()))
            }
            _ => None,
        }
    }
}

fn first_part(path: &str) -> Option<&str> {
    path.split('\\').next().filter(|part| !part.is_empty())
}

#[cfg(test)]
mod tests;
