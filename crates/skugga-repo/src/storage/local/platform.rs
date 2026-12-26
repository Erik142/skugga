//! Open flags, permissions and flushing directories, which differ between operating systems.

#[cfg(unix)]
pub(super) use unix::*;
#[cfg(windows)]
pub(super) use windows::*;

#[cfg(unix)]
mod unix {
    use std::fs::{DirBuilder, File, Metadata, OpenOptions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;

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

    /// Makes the names of the entries durable.
    pub(in super::super) fn sync_directory(path: &Path) -> io::Result<()> {
        super::super::flush::flush(&File::open(path)?)
    }
}

/// Access is controlled by inherited access control lists.
#[cfg(windows)]
mod windows {
    use std::fs::{DirBuilder, Metadata, OpenOptions};
    use std::io;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Path;

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    /// Opens a link itself, which is then not a regular file.
    pub(in super::super) fn refuse_links(options: &mut OpenOptions) {
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    pub(in super::super) fn restrict_file(_: &mut OpenOptions) {}

    pub(in super::super) fn restrict_directory(_: &mut DirBuilder) {}

    pub(in super::super) fn is_owner_only(_: &Metadata) -> bool {
        false
    }

    /// Does nothing: access control lists are what controls access here. A directory could not
    /// be opened like a file either.
    pub(in super::super) fn remove_directory_acl(_: &Path) -> io::Result<()> {
        Ok(())
    }

    /// Does nothing until it is known how names become durable here.
    pub(in super::super) fn sync_directory(_: &Path) -> io::Result<()> {
        Ok(())
    }
}
