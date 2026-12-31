//! The volumes that a test can ask for.

/// A new partition with a file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewVolume {
    /// All that is free, if there is no number.
    pub mib: Option<u32>,
    pub file_system: FileSystem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSystem {
    Ntfs {
        /// In bytes. Not smaller than a sector of the disk.
        cluster_size: u32,
    },
    /// Needs more than 32 MiB, because it has at least 65527 clusters.
    Fat32,
}

impl NewVolume {
    /// For `New-Partition`.
    pub(super) fn size(self) -> String {
        match self.mib {
            Some(mib) => format!("-Size {mib}MB"),
            None => "-UseMaximumSize".to_owned(),
        }
    }
}

impl FileSystem {
    /// For `Format-Volume`.
    pub(super) fn arguments(self) -> String {
        match self {
            FileSystem::Ntfs { cluster_size } => {
                format!("-FileSystem NTFS -AllocationUnitSize {cluster_size}")
            }
            FileSystem::Fat32 => "-FileSystem FAT32".to_owned(),
        }
    }
}
