//! The image of a disk, and how the programs are told which one is meant.

use std::path::{Path, PathBuf};

use super::programs::Start;
use super::volumes::NewVolume;

/// The path of a disk image that lies directly in a directory of the harness, and cannot end the
/// quotes or the line of a script.
#[derive(Debug, Clone)]
pub struct Image {
    path: PathBuf,
    /// Whether it lies on the volume of another image, which is mounted to a folder.
    is_nested: bool,
}

/// Of the images that the harness makes empty, and of those with the content of another file.
const VHDX: &str = "vhdx";
pub const FIXED: &str = "vhd";

impl Image {
    pub fn new(directory: &Path, path: PathBuf) -> Result<Self, String> {
        Self::with_extension(directory, path, VHDX)
    }

    /// For an image of [`super::fixed`].
    pub fn fixed(directory: &Path, path: PathBuf) -> Result<Self, String> {
        Self::with_extension(directory, path, FIXED)
    }

    fn with_extension(directory: &Path, path: PathBuf, extension: &str) -> Result<Self, String> {
        let stem = path.file_stem().and_then(|stem| stem.to_str());
        let plain = |stem: &str| {
            stem.chars()
                .all(|it| it.is_ascii_alphanumeric() || it == '-')
        };
        let is_safe =
            |path: &str| !path.contains(|it: char| !(' '..='~').contains(&it) || it == '"');
        if path.parent() == Some(directory)
            && path.extension().is_some_and(|it| it == extension)
            && stem.is_some_and(plain)
            && path.to_str().is_some_and(is_safe)
        {
            Ok(Self {
                path,
                is_nested: false,
            })
        } else {
            Err(format!("{} is no image of the harness", path.display()))
        }
    }

    /// For an image whose directory is a mounted volume of another image.
    pub fn nested(directory: &Path, path: PathBuf) -> Result<Self, String> {
        let image = Self::new(directory, path)?;
        Ok(Self {
            is_nested: true,
            ..image
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A line for `diskpart`.
    pub(super) fn create(&self, mib: u32) -> String {
        let path = self.path.display();
        format!("create vdisk file=\"{path}\" maximum={mib} type=expandable")
    }

    /// A line for `diskpart`.
    pub(super) fn select(&self) -> String {
        format!("select vdisk file=\"{}\"", self.path.display())
    }

    /// For PowerShell. `verb` is `Get`, `Mount` or `Dismount`. Each opens the file itself, so it
    /// does not matter how others name it, and needs no pause:
    /// <https://learn.microsoft.com/windows-hardware/drivers/storage/msft-diskimage-dismount>
    pub(super) fn disk_image(&self, verb: &str) -> String {
        let path = self.path.display().to_string().replace('\'', "''");
        let kind = match self.path.extension() {
            Some(extension) if extension == FIXED => "VHD",
            _ => "VHDX",
        };
        format!("{verb}-DiskImage -ImagePath '{path}' -StorageType {kind}")
    }
}

/// The disk of an attached image. Every script finds it by the file of the image.
#[derive(Debug, Clone, Copy)]
pub struct AttachedDisk<'a> {
    image: &'a Image,
    /// What Windows said about the file of the image. It never selects a disk.
    number: u32,
}

impl<'a> AttachedDisk<'a> {
    pub const fn new(image: &'a Image, number: u32) -> Self {
        Self { image, number }
    }

    pub const fn image(&self) -> &'a Image {
        self.image
    }

    /// Lists all disks with a mark at the one of the image.
    pub(super) fn selected(self) -> Start {
        if !self.image.is_nested {
            return Start::Diskpart(vec![self.image.select(), "list disk".to_owned()]);
        }
        // What follows the mark is only for a message.
        let find = self.find();
        Start::PowerShell(format!(
            "{find}$disk | ForEach-Object {{ '* Disk {{0}}' -f $_.Number }}; $image | Format-List; \
             Get-Disk | Format-List Number, BusType, PartitionStyle, IsOffline, Path"
        ))
    }

    /// Both ways stop at the first step that fails, so only a partition that was just made on the
    /// disk is formatted. A disk that has partitions already is refused.
    pub(super) fn format(self) -> Start {
        if !self.image.is_nested {
            return Start::Diskpart(vec![
                self.image.select(),
                "create partition primary".to_owned(),
                "format fs=ntfs quick label=TEST".to_owned(),
            ]);
        }
        let find = self.find_expected();
        Start::PowerShell(format!(
            "{find}$disk[0] | Initialize-Disk -PartitionStyle MBR -PassThru -Confirm:$false \
             | New-Partition -UseMaximumSize \
             | Format-Volume -FileSystem NTFS -NewFileSystemLabel TEST -Confirm:$false"
        ))
    }

    /// Adds a partition with a file system. An empty disk becomes one with a GPT first, on which
    /// Windows also makes its reserved partition. Stops at the first step that fails, so only the
    /// partition that was just made is formatted. Unlike `diskpart`, this needs no pause.
    pub(super) fn add_volume(self, new: NewVolume) -> Start {
        let (find, place) = (self.find_expected(), new.place());
        let file_system = new.file_system.arguments();
        Start::PowerShell(format!(
            "{find}$target = $disk[0]; if ($target.PartitionStyle -eq 'RAW') {{ \
             $target = $target | Initialize-Disk -PartitionStyle GPT -PassThru -Confirm:$false }}; \
             $target | New-Partition {place} \
             | Format-Volume {file_system} -NewFileSystemLabel TEST -Confirm:$false"
        ))
    }

    /// Takes the disk offline, or brings it online.
    pub(super) fn set_offline(self, offline: bool) -> Start {
        let find = self.find_expected();
        Start::PowerShell(format!("{find}$disk[0] | Set-Disk -IsOffline ${offline}"))
    }

    /// Windows then refuses every write to the disk, and keeps using its volumes.
    pub(super) fn set_read_only(self) -> Start {
        let find = self.find_expected();
        Start::PowerShell(format!("{find}$disk[0] | Set-Disk -IsReadOnly $true"))
    }

    /// Finds the disk, and stops unless it is the one that was checked.
    fn find_expected(self) -> String {
        let (find, number) = (self.find(), self.number);
        format!(
            "{find}if ($disk.Count -ne 1 -or $disk[0].Number -ne {number} \
             -or $disk[0].BusType -ne 'File Backed Virtual') {{ \
             throw ('disk {number} was expected, not: ' + ($disk | Out-String)) }}; "
        )
    }

    /// The only way for a nested image, whose disk `diskpart` does not find, although it opens the
    /// file and Windows has attached it (seen in version 10.0.26100.1150). An image that is not
    /// attached has no number, and without one `Get-Disk` would return every disk.
    fn find(self) -> String {
        let get = self.image.disk_image("Get");
        format!("$image = {get}; $disk = @(if ($image.Attached) {{ $image | Get-Disk }}); ")
    }
}
