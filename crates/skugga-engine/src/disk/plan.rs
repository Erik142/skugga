//! What is done with each partition of a disk (vss-backup BR-01).

use skugga_format::gpt::{Gpt, Partition, SectorSize};
use skugga_format::manifest::{Consistency, Encryption, FileSystem, Guid, Stream, StreamContent};
use skugga_format::region_map::AllocationUnit;

use super::bitmap::VolumeBitmap;
use super::source::{Part, SnapshotSource};
use super::{BitLocker, Volume};
use crate::Error;
use crate::backup::partitions::{Planned, RESERVED, skip, unknown};
use crate::ntfs::volume::Failure;
use crate::probe::{self, BOOT_SECTOR_LEN};
use crate::report::Warning;
use crate::source::{BlockSource, read_range};

/// Basic data, EBD0A0A2-B9E5-4433-87C0-68B6B72699C7. No other type is stored from a snapshot.
const BASIC_DATA: Guid = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];

/// Decided before there is a snapshot.
pub(super) enum Treatment {
    /// Stored from the snapshot of this volume.
    Stored(Volume),
    /// Microsoft reserved. Recorded without its content.
    Reserved,
    /// Left out by the user. Recorded without its content.
    Excluded,
}

/// Decides about all partitions, in the order of the table. `exclude` has partition numbers. At
/// least one partition has to be stored.
pub(super) fn decide(
    gpt: &Gpt,
    volumes: &[Volume],
    exclude: &[u32],
) -> Result<Vec<Treatment>, Error> {
    let is_listed = |number: &u32| gpt.partitions.iter().any(|it| it.number == *number);
    if !exclude.iter().all(is_listed) {
        return Err(Error::InvalidArgument {
            detail: "an excluded partition is not in the partition table".into(),
        });
    }
    let sector_size = u64::from(gpt.sector_size.bytes());
    let treat = |partition: &Partition| {
        if exclude.contains(&partition.number) {
            return Ok(Treatment::Excluded);
        }
        // The partition table was checked against the size of the disk.
        let place = (partition.first_lba * sector_size, partition.len);
        treatment(partition, place, volumes)
    };
    let treatments: Vec<_> = gpt.partitions.iter().map(treat).collect::<Result<_, _>>()?;
    let is_stored = |it: &Treatment| matches!(it, Treatment::Stored(_));
    if !treatments.iter().any(is_stored) {
        return Err(Error::InvalidArgument {
            detail: "no partition is left to store".into(),
        });
    }
    Ok(treatments)
}

/// `place` is the offset and length of the partition in bytes. A partition without a volume of
/// the same place is refused, because nothing would keep its content from changing.
fn treatment(
    partition: &Partition,
    place: (u64, u64),
    volumes: &[Volume],
) -> Result<Treatment, Error> {
    let number = partition.number;
    let unsupported = |what| Error::UnsupportedPartition {
        partition: number,
        what,
    };
    if partition.type_guid == RESERVED {
        return Ok(Treatment::Reserved);
    }
    if partition.type_guid != BASIC_DATA {
        return Err(unsupported(
            "it is not a basic data partition; --exclude leaves it out",
        ));
    }
    let volume = volumes.iter().find(|it| (it.offset, it.len) == place);
    let volume = volume.ok_or_else(|| {
        unsupported("it has no volume of its own on this disk; --exclude leaves it out")
    })?;
    // Before the file system, which Windows cannot tell of a locked volume.
    match volume.bitlocker {
        BitLocker::Locked | BitLocker::Converting => {
            Err(Error::EncryptedVolume { partition: number })
        }
        BitLocker::Off | BitLocker::Unlocked if !volume.is_ntfs => Err(unsupported(
            "its volume does not hold NTFS; --exclude leaves it out",
        )),
        BitLocker::Off | BitLocker::Unlocked => Ok(Treatment::Stored(volume.clone())),
    }
}

/// The partitions to take snapshots of, each with its number.
pub(super) fn stored(gpt: &Gpt, treatments: &[Treatment]) -> Vec<(u32, Volume)> {
    let pairs = gpt.partitions.iter().zip(treatments);
    pairs
        .filter_map(|(partition, treatment)| match treatment {
            Treatment::Stored(volume) => Some((partition.number, volume.clone())),
            Treatment::Reserved | Treatment::Excluded => None,
        })
        .collect()
}

/// Looks for the used clusters of all partitions. `treatments` has one for each, and `source` a
/// snapshot of each that is stored.
pub(super) fn plan<'a>(
    source: &'a SnapshotSource<'_>,
    gpt: &Gpt,
    treatments: &[Treatment],
) -> Result<(Vec<Planned<'a>>, Vec<Warning>), Error> {
    let mut planned = Vec::new();
    let mut warnings = Vec::new();
    for (index, (partition, treatment)) in (0..).zip(gpt.partitions.iter().zip(treatments)) {
        let stream = unknown(index, partition, source.provenance().consistency);
        planned.push(match treatment {
            Treatment::Stored(volume) => {
                let part = source.parts.iter().find(|it| it.volume == *volume);
                let part = part.expect("every volume to store has a snapshot");
                let (planned, doubt) = examine(source, part, gpt.sector_size, stream)?;
                warnings.extend(doubt);
                with_encryption(planned, volume, &mut warnings)
            }
            Treatment::Reserved => skip(source, gpt.sector_size, stream, &mut warnings)?,
            Treatment::Excluded => {
                warnings.push(Warning::PartitionExcluded {
                    partition: partition.number,
                });
                excluded(stream)
            }
        });
    }
    Ok((planned, warnings))
}

/// Decides what to store of a volume. If its allocation data is in doubt, that is everything, and
/// the reason is returned too.
fn examine<'a>(
    source: &'a SnapshotSource<'_>,
    part: &'a Part,
    sector_size: SectorSize,
    mut stream: Stream,
) -> Result<(Planned<'a>, Option<Warning>), Error> {
    let start = part.volume.offset;
    // A partition has at least one sector.
    let boot_sector = read_range(source, start..start + BOOT_SECTOR_LEN)?;
    let boot = match probe::FileSystem::identify(&boot_sector) {
        probe::FileSystem::Ntfs(boot) => Some(boot),
        probe::FileSystem::InvalidNtfs | probe::FileSystem::Unknown => None,
        probe::FileSystem::BitLocker => {
            return Err(Error::EncryptedVolume {
                partition: stream.partition_number,
            });
        }
    };
    // Windows says so, whatever the boot sector looks like.
    stream.file_system = FileSystem::Ntfs;
    stream.encryption = Encryption::None;
    stream.volume_serial = boot.map_or(0, |boot| boot.serial_number);
    let bitmap = match VolumeBitmap::read(source, part, &boot_sector, sector_size) {
        Ok(bitmap) => bitmap,
        Err(Failure::Read(error)) => return Err(error),
        Err(Failure::Doubt(reason)) => {
            let warning = Warning::AllSectorsStored {
                partition: stream.partition_number,
                reason,
            };
            return Ok((Planned { stream, used: None }, Some(warning)));
        }
    };
    let boot = boot.expect("the bitmap is only trusted if the boot sector is valid");
    stream.content = StreamContent::UsedUnits;
    stream.allocation_unit =
        AllocationUnit::new(boot.cluster_size).expect("a cluster size is a valid allocation unit");
    let used = Box::new(move |window| bitmap.within(window));
    let used = Some(used as _);
    Ok((Planned { stream, used }, None))
}

/// Records that the content of `volume` is encrypted, which its snapshot does not show.
fn with_encryption<'a>(
    mut planned: Planned<'a>,
    volume: &Volume,
    warnings: &mut Vec<Warning>,
) -> Planned<'a> {
    if let Some(warning) = decrypted(planned.stream.partition_number, volume) {
        planned.stream.encryption = Encryption::BitLocker;
        warnings.push(warning);
    }
    planned
}

/// What to say if the content of a volume that is stored is encrypted on the disk.
pub(super) fn decrypted(partition: u32, volume: &Volume) -> Option<Warning> {
    let is_unlocked = volume.bitlocker == BitLocker::Unlocked;
    is_unlocked.then_some(Warning::StoredDecrypted { partition })
}

/// `stream` as [`unknown`] made it, without its content.
fn excluded<'a>(stream: Stream) -> Planned<'a> {
    let stream = Stream {
        content: StreamContent::NotStored,
        consistency: Consistency::NotApplicable,
        ..stream
    };
    Planned { stream, used: None }
}
