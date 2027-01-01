//! The volumes that a test can ask for.

/// A new partition with a file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewVolume {
    /// From the start of the disk. The first place that is free, if there is no number.
    pub start_mib: Option<u32>,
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
    pub(super) fn place(self) -> String {
        let size = match self.mib {
            Some(mib) => format!("-Size {mib}MB"),
            None => "-UseMaximumSize".to_owned(),
        };
        match self.start_mib {
            Some(start) => format!("-Offset {start}MB {size}"),
            None => size,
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
