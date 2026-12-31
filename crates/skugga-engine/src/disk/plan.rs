//! What is done with each partition of a disk.

use skugga_format::gpt::Gpt;

use super::Volume;
use super::source::SnapshotSource;
use crate::Error;
use crate::backup::partitions::{Planned, RESERVED, examine, skip, unknown};
use crate::report::Warning;
use crate::source::BlockSource;

/// Decided before there is a snapshot.
pub(super) enum Treatment {
    /// Stored from the snapshot of this volume.
    Stored(Volume),
    /// Microsoft reserved. Recorded without its content.
    Reserved,
}

/// Decides about all partitions, in the order of the table. A partition without a volume of the
/// same place is refused, because nothing would keep its content from changing.
pub(super) fn decide(gpt: &Gpt, volumes: &[Volume]) -> Result<Vec<Treatment>, Error> {
    let sector_size = u64::from(gpt.sector_size.bytes());
    let mut treatments = Vec::new();
    for partition in &gpt.partitions {
        if partition.type_guid == RESERVED {
            treatments.push(Treatment::Reserved);
            continue;
        }
        // The partition table was checked against the size of the disk.
        let place = (partition.first_lba * sector_size, partition.len);
        let volume = volumes.iter().find(|it| (it.offset, it.len) == place);
        let volume = volume.ok_or(Error::UnsupportedPartition {
            partition: partition.number,
            what: "it has no volume",
        })?;
        treatments.push(Treatment::Stored(volume.clone()));
    }
    Ok(treatments)
}

/// Looks for the used clusters of all partitions. `treatments` has one for each.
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
            Treatment::Stored(_) => examine(source, gpt.sector_size, stream, &mut warnings)?,
            Treatment::Reserved => skip(source, gpt.sector_size, stream, &mut warnings)?,
        });
    }
    Ok((planned, warnings))
}
