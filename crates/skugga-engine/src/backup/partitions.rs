//! What is stored of each partition.

use std::io;
use std::ops::Range;
use std::path::Path;

use skugga_format::gpt::{Gpt, MICROSOFT_RESERVED, Partition, SectorSize};
use skugga_format::manifest::{
    Consistency, Encryption, FileSystem, Guid, NOT_STORED_UNIT, Stream, StreamContent,
};
use skugga_format::region_map::AllocationUnit;

use crate::Error;
use crate::probe::{self, Allocation};
use crate::report::Warning;
use crate::signature;
use crate::source::{BlockSource, Provenance, read_range};

/// The unit of partitions whose allocation is not known.
const DEFAULT_UNIT: u32 = 4096;

/// Basic data, EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, and Windows recovery,
/// DE94BBA4-06D1-4D40-A16A-BFD50179D6AC. Only they say that a partition is one NTFS volume: a
/// dynamic disk or a RAID member can start like one and hold other data.
const WINDOWS_DATA: [Guid; 2] = [
    [
        0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99,
        0xC7,
    ],
    [
        0xA4, 0xBB, 0x94, 0xDE, 0xD1, 0x06, 0x40, 0x4D, 0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6,
        0xAC,
    ],
];
/// A Microsoft reserved partition is at most this large.
const MAX_RESERVED_LEN: u64 = 128 << 20;

/// A partition and where its used units are recorded.
pub(crate) struct Planned<'a> {
    /// Its maps are missing until they are stored.
    pub(crate) stream: Stream,
    /// Present if and only if the content is [`StreamContent::UsedUnits`].
    pub(crate) used: Option<UsedWithin<'a>>,
}

/// Returns one bit for each cluster in a range of bytes of the partition, as
/// [`UsedClusters::within`](probe::UsedClusters::within) does. The allocation unit of the stream
/// is a cluster.
pub(crate) type UsedWithin<'a> = Box<dyn Fn(Range<u64>) -> Result<Vec<u8>, Error> + 'a>;

/// Decides about all partitions, in the order of the table. Reads only file system metadata.
pub(super) fn plan<'a>(
    source: &'a dyn BlockSource,
    gpt: &Gpt,
) -> Result<(Vec<Planned<'a>>, Vec<Warning>), Error> {
    let mut planned = Vec::new();
    let mut warnings = Vec::new();
    for (index, partition) in (0..).zip(&gpt.partitions) {
        let stream = unknown(index, partition, source.provenance().consistency);
        planned.push(if partition.type_guid == MICROSOFT_RESERVED {
            skip(source, gpt.sector_size, stream, &mut warnings)?
        } else {
            examine(source, gpt.sector_size, stream, &mut warnings)?
        });
    }
    Ok((planned, warnings))
}

/// Records a reserved partition without its content, in which nothing is worth keeping. Says so if
/// it may hold data.
pub(crate) fn skip<'a>(
    source: &dyn BlockSource,
    sector_size: SectorSize,
    stream: Stream,
    warnings: &mut Vec<Warning>,
) -> Result<Planned<'a>, Error> {
    let range = source_range(&stream, sector_size.bytes());
    let holds_data = stream.len > MAX_RESERVED_LEN || signature::has_content(source, &range)?;
    warnings.extend(holds_data.then_some(Warning::ReservedSkipped {
        partition: stream.partition_number,
        len: stream.len,
    }));
    Ok(without_content(stream))
}

/// `stream` without its content, and without what would describe that.
pub(crate) fn without_content<'a>(stream: Stream) -> Planned<'a> {
    let encryption = match stream.type_guid {
        MICROSOFT_RESERVED => Encryption::None,
        _ => Encryption::Unknown,
    };
    let stream = Stream {
        content: StreamContent::NotStored,
        consistency: Consistency::NotApplicable,
        encryption,
        file_system: FileSystem::Unknown,
        allocation_unit: AllocationUnit::new(NOT_STORED_UNIT)
            .expect("the format has a valid unit for this"),
        volume_serial: 0,
        map_ids: Vec::new(),
        ..stream
    };
    Planned { stream, used: None }
}

/// `stream` is returned as it is unless it holds NTFS. BitLocker is refused.
pub(crate) fn examine<'a>(
    source: &'a dyn BlockSource,
    sector_size: SectorSize,
    mut stream: Stream,
    warnings: &mut Vec<Warning>,
) -> Result<Planned<'a>, Error> {
    let range = source_range(&stream, sector_size.bytes());
    let fixed = &FixedBootSector::read(source, range.start)?;
    let boot = match probe::FileSystem::probe(fixed, range.clone())? {
        probe::FileSystem::Ntfs(boot) => Some(boot),
        probe::FileSystem::InvalidNtfs => None,
        probe::FileSystem::BitLocker => {
            return Err(Error::EncryptedVolume {
                partition: stream.partition_number,
            });
        }
        probe::FileSystem::Unknown => {
            return Ok(Planned { stream, used: None });
        }
    };
    stream.file_system = FileSystem::Ntfs;
    stream.encryption = Encryption::None;
    stream.volume_serial = boot.map_or(0, |boot| boot.serial_number);
    let mut used: Option<UsedWithin<'_>> = None;
    match allocation(fixed, range, sector_size, &stream.type_guid)? {
        Allocation::Used(clusters) => {
            let boot = boot.expect("clusters are only read if the boot sector is valid");
            stream.content = StreamContent::UsedUnits;
            stream.allocation_unit = AllocationUnit::new(boot.cluster_size)
                .expect("a cluster size is a valid allocation unit");
            used = Some(Box::new(move |window| clusters.within(source, window)));
        }
        Allocation::AllUsed { reason } => warnings.push(Warning::AllSectorsStored {
            partition: stream.partition_number,
            reason,
        }),
    }
    Ok(Planned { stream, used })
}

/// What has to be stored of an NTFS volume in a partition of this type.
fn allocation(
    source: &dyn BlockSource,
    range: Range<u64>,
    sector_size: SectorSize,
    type_guid: &Guid,
) -> Result<Allocation, Error> {
    if WINDOWS_DATA.contains(type_guid) {
        return Allocation::read(source, range, sector_size);
    }
    Ok(Allocation::AllUsed {
        reason: "the partition type does not say that it holds NTFS",
    })
}

/// A source whose content at the start of a partition was read once and stays the same.
///
/// The unit of the stream and the used clusters come from separate looks at the boot sector. If
/// the source changed in between, they would not fit together.
struct FixedBootSector<'a> {
    source: &'a dyn BlockSource,
    range: Range<u64>,
    bytes: Vec<u8>,
}

impl<'a> FixedBootSector<'a> {
    /// `start` is the position of a partition, which has at least one sector.
    fn read(source: &'a dyn BlockSource, start: u64) -> Result<Self, Error> {
        let range = start..start + u64::from(SectorSize::B512.bytes());
        let bytes = read_range(source, range.clone())?;
        Ok(Self {
            source,
            range,
            bytes,
        })
    }
}

impl BlockSource for FixedBootSector<'_> {
    fn size(&self) -> u64 {
        self.source.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.source.read_at(offset, buf)?;
        let start = offset.max(self.range.start);
        let end = self.range.end.min(offset + buf.len() as u64);
        if start < end {
            // Both ends are inside the sector and inside the buffer.
            let fixed = (start - self.range.start) as usize..(end - self.range.start) as usize;
            buf[(start - offset) as usize..(end - offset) as usize]
                .copy_from_slice(&self.bytes[fixed]);
        }
        Ok(())
    }

    fn check_unchanged(&self) -> io::Result<()> {
        self.source.check_unchanged()
    }

    fn provenance(&self) -> Provenance {
        self.source.provenance()
    }

    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        self.source.expect_outside(repository)
    }
}

/// The position of a partition in the source, in bytes.
pub(super) const fn source_range(stream: &Stream, sector_size: u32) -> Range<u64> {
    // The partition table was checked against the size of the source.
    let start = stream.first_lba * sector_size as u64;
    start..start + stream.len
}

/// A partition of which every sector is stored.
pub(crate) fn unknown(index: u32, partition: &Partition, consistency: Consistency) -> Stream {
    Stream {
        index,
        partition_number: partition.number,
        type_guid: partition.type_guid,
        partition_guid: partition.guid,
        attributes: partition.attributes,
        first_lba: partition.first_lba,
        len: partition.len,
        allocation_unit: AllocationUnit::new(DEFAULT_UNIT)
            .expect("4096 is a valid allocation unit"),
        content: StreamContent::AllSectors,
        consistency,
        encryption: Encryption::Unknown,
        file_system: FileSystem::Unknown,
        name: partition.name,
        volume_serial: 0,
        map_ids: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemorySource;

    #[test]
    fn only_the_boot_sector_is_fixed() {
        let mut bytes = vec![1; 512];
        bytes[511] = 2;
        let source = FixedBootSector {
            source: &MemorySource::new(vec![0; 2048]),
            range: 512..1024,
            bytes,
        };
        for (offset, expected) in [
            (510, [0, 0, 1, 1]),
            (512, [1; 4]),
            (1022, [1, 2, 0, 0]),
            (508, [0; 4]),
            (1024, [0; 4]),
        ] {
            let mut bytes = [9; 4];
            source.read_at(offset, &mut bytes).unwrap();
            assert_eq!(bytes, expected, "{offset}");
        }
        let mut all = [9; 2048];
        source.read_at(0, &mut all).unwrap();
        assert_eq!(all.iter().filter(|&&byte| byte != 0).count(), 512);
    }
}
