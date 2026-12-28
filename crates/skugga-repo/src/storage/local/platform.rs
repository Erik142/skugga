//! Open flags, permissions and flushing directories, which differ between operating systems.

#[cfg(unix)]
pub(super) use unix::*;
#[cfg(windows)]
pub(super) use windows::*;

#[cfg(unix)]
mod unix {
    use std::fs::{self, DirBuilder, DirEntry, File, Metadata, OpenOptions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    use super::super::durability::VolumeKind;

    /// `O_NOFOLLOW`, which `std` does not export. On a platform without a value here this does
    /// not compile, instead of following links.
    #[cfg(target_vendor = "apple")]
    const NO_FOLLOW: i32 = 0x100;
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        any(target_arch = "x86_64", target_arch = "x86", target_arch = "riscv64")
    ))]
    const NO_FOLLOW: i32 = 0o400_000;
    #[cfg(all(
        any(target_os = "linux", target_os = "android"),
        any(target_arch = "aarch64", target_arch = "arm")
    ))]
    const NO_FOLLOW: i32 = 0o100_000;

    /// Removes what is no directory. A link is removed, not what it leads to.
    pub(in super::super) fn remove_file_or_link(entry: &DirEntry) -> io::Result<()> {
        fs::remove_file(entry.path())
    }

    /// Makes opening fail if the last part of the path is a link.
    pub(in super::super) fn refuse_links(options: &mut OpenOptions) {
        options.custom_flags(NO_FOLLOW);
    }

    pub(in super::super) fn restrict_file(options: &mut OpenOptions) {
        options.mode(0o600);
    }

    pub(in super::super) fn restrict_directory(builder: &mut DirBuilder) {
        builder.mode(0o700);
    }

    pub(in super::super) fn is_owner_only(metadata: &Metadata) -> bool {
        metadata.permissions().mode() & 0o077 == 0
    }

    pub(in super::super) fn remove_directory_acl(path: &Path) -> io::Result<()> {
        skugga_os::remove_acl(&File::open(path)?)
    }

    /// Opens a directory so that it can be flushed.
    pub(in super::super) fn open_directory(path: &Path) -> io::Result<File> {
        File::open(path)
    }

    /// Not needed here, because every error of a flush is a failure.
    pub(in super::super) fn volume_kind(_: &File) -> Option<VolumeKind> {
        None
    }
}

/// Access is controlled by inherited access control lists.
#[cfg(windows)]
mod windows {
    use std::fs::{self, DirBuilder, DirEntry, File, Metadata, OpenOptions};
    use std::io;
    use std::os::windows::fs::{FileTypeExt, OpenOptionsExt};
    use std::path::Path;

    use skugga_os::Volume;

    use super::super::durability::VolumeKind;

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    /// Without it, a directory cannot be opened.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

    /// Removes what is no directory. A link is removed, not what it leads to.
    ///
    /// A link to a directory, or a junction, is removed like a directory. `remove_file` would
    /// fail with an error that looks like a file that somebody holds.
    pub(in super::super) fn remove_file_or_link(entry: &DirEntry) -> io::Result<()> {
        if entry.file_type()?.is_symlink_dir() {
            return fs::remove_dir(entry.path());
        }
        fs::remove_file(entry.path())
    }

    /// Opens a link itself, which is then not a regular file.
    pub(in super::super) fn refuse_links(options: &mut OpenOptions) {
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    pub(in super::super) fn restrict_file(_: &mut OpenOptions) {}

    pub(in super::super) fn restrict_directory(_: &mut DirBuilder) {}

    pub(in super::super) fn is_owner_only(_: &Metadata) -> bool {
        false
    }

    /// Does nothing: access control lists are what controls access here.
    pub(in super::super) fn remove_directory_acl(_: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Opens a directory so that it can be flushed, which needs write access.
    pub(in super::super) fn open_directory(path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.write(true);
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        options.open(path)
    }

    /// `None` if Windows does not tell.
    pub(in super::super) fn volume_kind(directory: &File) -> Option<VolumeKind> {
        let volume = skugga_os::volume(directory).ok()?;
        Some(match volume {
            Volume::Remote => VolumeKind::Share,
            Volume::LocalNtfs => VolumeKind::LocalNtfs,
            Volume::OtherLocal => VolumeKind::OtherLocal,
        })
    }
}
