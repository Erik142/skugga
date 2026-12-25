//! File identity, link counts and open flags, which `std` only offers for each operating system.

#[cfg(not(unix))]
pub(super) use other::*;
#[cfg(unix)]
pub(super) use unix::*;

#[cfg(unix)]
mod unix {
    use std::fs::{Metadata, OpenOptions};
    use std::io;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    use crate::Error;

    // `O_NOFOLLOW` and `O_NONBLOCK`, which `std` does not export. On a platform without values
    // here this does not compile, instead of following links.
    #[cfg(target_vendor = "apple")]
    const NO_FOLLOW: i32 = 0x100;
    #[cfg(target_vendor = "apple")]
    const NON_BLOCKING: i32 = 0x4;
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
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const NON_BLOCKING: i32 = 0o4_000;

    /// Which file or directory something is, whatever path led to it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) struct FileId {
        device: u64,
        inode: u64,
    }

    impl FileId {
        pub(in super::super) fn of(metadata: &Metadata) -> io::Result<Self> {
            Ok(Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            })
        }
    }

    /// How many names a file has.
    pub(in super::super) fn link_count(metadata: &Metadata) -> io::Result<u64> {
        Ok(metadata.nlink())
    }

    /// Makes opening fail if the last part of the path is a link, and not wait for the other end
    /// of a FIFO.
    pub(in super::super) fn refuse_links_and_waiting(options: &mut OpenOptions) {
        options.custom_flags(NO_FOLLOW | NON_BLOCKING);
    }

    /// Gives nobody but the owner access to a file that is created.
    pub(in super::super) fn restrict_to_owner(options: &mut OpenOptions) {
        options.mode(0o600);
    }

    pub(in super::super) const fn expect_supported() -> Result<(), Error> {
        Ok(())
    }
}

/// Windows (M3) needs the volume serial number and file index, which stable `std` does not
/// offer. Until then nothing is written, instead of writing with weaker checks.
#[cfg(not(unix))]
mod other {
    use std::fs::{Metadata, OpenOptions};
    use std::io::{self, ErrorKind};

    use crate::Error;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) struct FileId;

    impl FileId {
        pub(in super::super) fn of(_: &Metadata) -> io::Result<Self> {
            Err(ErrorKind::Unsupported.into())
        }
    }

    pub(in super::super) fn link_count(_: &Metadata) -> io::Result<u64> {
        Err(ErrorKind::Unsupported.into())
    }

    pub(in super::super) fn refuse_links_and_waiting(_: &mut OpenOptions) {}

    pub(in super::super) fn restrict_to_owner(_: &mut OpenOptions) {}

    pub(in super::super) const fn expect_supported() -> Result<(), Error> {
        Err(Error::Unsupported {
            what: "restoring to a file on this operating system",
        })
    }
}
