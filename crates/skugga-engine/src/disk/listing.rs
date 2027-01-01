//! What the user has to know of a disk to choose its partitions.

use super::backup::read_layout;
use super::{DiskDescription, SourceDisk, Volume};
use crate::Error;
use crate::restore::partition_name;

/// A partition, and the volume of which a backup would take a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskPartition {
    /// Its number in the partition table, by which a backup excludes it.
    pub number: u32,
    /// In bytes.
    pub len: u64,
    /// Untrusted text, which can contain control characters.
    pub name: String,
    /// `None` if no volume has exactly the place of the partition.
    pub volume: Option<Volume>,
}

/// Reads the partitions from the tables of the disk, as a backup does. `description` is that of the
/// same disk.
pub fn partitions(
    disk: &dyn SourceDisk,
    description: &DiskDescription,
) -> Result<Vec<DiskPartition>, Error> {
    let gpt = read_layout(disk, description)?.gpt;
    let sector_size = u64::from(gpt.sector_size.bytes());
    let partitions = gpt.partitions.iter().map(|partition| {
        let place = (partition.first_lba * sector_size, partition.len);
        let mut volumes = description.volumes.iter();
        DiskPartition {
            number: partition.number,
            len: partition.len,
            name: partition_name(&partition.name),
            volume: volumes.find(|it| (it.offset, it.len) == place).cloned(),
        }
    });
    Ok(partitions.collect())
}
