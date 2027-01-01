//! Finds the disks that are never written (BR-02): those that Windows runs from, and those that
//! the operation itself reads. What cannot be found is unknown, which protects every disk.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::sync::Arc;

use skugga_os::{BackingImage, VolumeExtent};

use crate::collect::Deadline;
use crate::facts::{BusType, Places};
use crate::repository::RepositoryPlace;

/// How many disks may lie inside each other. Windows itself allows fewer, so only a wrong answer
/// leads to more.
pub(crate) const LEVELS: usize = 8;

/// What an operation reads while it writes a disk.
#[derive(Debug, Clone)]
pub struct Operation {
    repository: RepositoryPlace,
    source: Option<u32>,
}

impl Operation {
    /// Reads only the repository.
    pub const fn restore(repository: RepositoryPlace) -> Self {
        Self {
            repository,
            source: None,
        }
    }

    /// Also reads the disk with the number `source`.
    pub const fn clone(repository: RepositoryPlace, source: u32) -> Self {
        Self {
            repository,
            source: Some(source),
        }
    }
}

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
    fn bus_type(&self, disk: u32) -> io::Result<BusType>;
    /// The files with the content of a disk. Empty if it is no virtual disk.
    fn backing_images(&self, disk: u32) -> io::Result<Vec<BackingImage>>;
    /// Where a folder really is, with every link, mount point and mapped drive resolved: a path
    /// that starts with its volume, or with `\\?\UNC\` and a server that is reached by SMB. Fails
    /// with [`io::ErrorKind::HostUnreachable`] if there is no such server or share.
    fn final_path(&self, folder: &Path) -> io::Result<String>;
    /// What is in a folder, by names that are only compared, or looked for again.
    fn entries(&self, folder: &Path) -> io::Result<Vec<FolderEntry>>;
    /// The folder that this computer shares under this name. `None` if it has no such share.
    fn shared_folder(&self, name: &str) -> io::Result<Option<String>>;
}

#[derive(Debug, Clone)]
pub(crate) struct FolderEntry {
    pub(crate) name: String,
    /// Of any kind, also one to a folder, and a mount point.
    pub(crate) is_link: bool,
}

/// Also knows where on its disks a volume is. Only who does not write a disk needs this: one that is
/// written is protected as a whole.
pub(crate) trait Volumes: Computer {
    /// One for each part of the volume.
    fn extents_of(&self, volume: &VolumeName) -> io::Result<Vec<VolumeExtent>>;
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
    let missing = Err(crate::NoAnswer::Missing);
    Places {
        repository: missing.clone(),
        source: missing,
        ..find(crate::windows::ThisComputer, None, &Deadline::start())
    }
}

/// Without an operation, there is no repository and no source.
pub(crate) fn find<C: Computer>(
    computer: C,
    operation: Option<&Operation>,
    deadline: &Deadline,
) -> Places {
    let computer = Arc::new(computer);
    let windows = |computer: &C| disks_below(computer, &[computer.windows_folder()?]);
    let boot = |computer: &C| disks_below(computer, &[computer.system_partition()?]);
    let page_files = |computer: &C| disks_below(computer, &computer.page_files()?);
    let mut places = Places {
        windows: deadline.query(&computer, windows),
        boot: deadline.query(&computer, boot),
        page_files: deadline.query(&computer, page_files),
        repository: Ok(Vec::new()),
        source: Ok(Vec::new()),
    };
    if let Some(operation) = operation.cloned() {
        let Operation { repository, source } = operation;
        let source = BTreeSet::from_iter(source);
        places.repository = deadline.query(&computer, move |it| repository.disks(it));
        places.source = deadline.query(&computer, move |it| with_outer_disks(it, source));
    }
    places
}

/// The disks of the volumes with these files, and the disks that those lie on.
pub(crate) fn disks_below<C: Computer>(computer: &C, files: &[String]) -> io::Result<Vec<u32>> {
    with_outer_disks(computer, disks_with(computer, files)?)
}

/// Where the volumes with these files are, and those that hold the files of the virtual disks among
/// them, down to disks that are not virtual.
pub(crate) fn volumes_below<C: Volumes>(
    computer: &C,
    mut files: Vec<String>,
) -> io::Result<Vec<VolumeExtent>> {
    let mut found = Vec::new();
    for _ in 0..LEVELS {
        let extents = extents_with(computer, &files)?;
        let disks = extents.iter().map(|extent| extent.disk).collect();
        found.extend(extents);
        files = files_of(computer, &disks)?;
        if files.is_empty() {
            return Ok(found);
        }
    }
    Err(io::Error::other("too many disks inside each other"))
}

/// Adds the disks that hold the files of the virtual ones, down to those that are not virtual.
fn with_outer_disks<C: Computer>(computer: &C, disks: BTreeSet<u32>) -> io::Result<Vec<u32>> {
    let mut found = BTreeSet::new();
    let mut level = disks;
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

/// Empty only if there are no files.
fn extents_with<C: Volumes>(computer: &C, files: &[String]) -> io::Result<Vec<VolumeExtent>> {
    let mut found = Vec::new();
    for file in files {
        let volume = VolumeName::of(file).ok_or(io::ErrorKind::InvalidData)?;
        let extents = computer.extents_of(&volume)?;
        if extents.is_empty() {
            return Err(io::Error::other("a volume that is on no disk"));
        }
        found.extend(extents);
    }
    Ok(found)
}

/// The files with the content of the virtual ones of these disks. Fails for a disk of a storage
/// pool, because Windows does not say here which disks the pool is made of.
fn files_of<C: Computer>(computer: &C, disks: &BTreeSet<u32>) -> io::Result<Vec<String>> {
    let mut files = Vec::new();
    for disk in disks {
        if computer.bus_type(*disk)? == BusType::STORAGE_SPACES {
            return Err(io::Error::other("a disk of a storage pool"));
        }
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
