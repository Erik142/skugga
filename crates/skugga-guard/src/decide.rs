//! The decision. It does no input or output, so that every rule is tested on every system.

use skugga_os::PartitionType;

use crate::facts::{
    Answer, BackingFile, BusType, Confirmed, DiskFacts, Facts, Identity, NoAnswer, Places, Typed,
};
use crate::ledger::Entry;
use crate::refused::{GuardRefused, Place, Query, Reason};

/// Says that one disk may be written. It is as true as the facts were, and is no access to the
/// disk.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub(crate) struct Grant {
    disk: u32,
    identity: Identity,
    model: Option<String>,
}

impl Grant {
    pub const fn disk(&self) -> u32 {
        self.disk
    }

    /// The disk that was examined. Another identity later means another disk.
    pub const fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// Refuses the disk unless new answers about it are complete, and give the same identity.
    pub fn expect_same(&self, disk: &DiskFacts) -> Result<(), GuardRefused> {
        let reason = match Known::from_answers(disk) {
            Ok(known) if known.identity != self.identity => Reason::IdentityChanged,
            Ok(known) if known.is_pool_member => Reason::PoolMember,
            Ok(_) => return Ok(()),
            Err(reason) => reason,
        };
        let disk = self.disk;
        Err(GuardRefused { disk, reason })
    }
}

/// What a program was built for.
#[derive(Debug, Clone, Copy)]
enum Build {
    VirtualDisksOnly,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no program can write to a physical disk yet (FR-10)"
        )
    )]
    PhysicalDisks,
}

/// Decides whether the disk may be written, and otherwise names the first condition that failed.
pub(crate) fn decide(facts: &Facts) -> Result<Grant, GuardRefused> {
    decide_for(Build::VirtualDisksOnly, facts)
}

fn decide_for(build: Build, facts: &Facts) -> Result<Grant, GuardRefused> {
    let disk = facts.disk.requested;
    match examine(build, facts) {
        Ok(Known {
            identity, model, ..
        }) => Ok(Grant {
            disk,
            identity,
            model,
        }),
        Err(reason) => Err(GuardRefused { disk, reason }),
    }
}

fn examine(build: Build, facts: &Facts) -> Result<Known, Reason> {
    let known = Known::from_answers(&facts.disk)?;
    if known.identity.bus_type == BusType::FILE_BACKED_VIRTUAL {
        check_virtual_disk(&known, facts)?;
    } else {
        match build {
            Build::VirtualDisksOnly => return Err(Reason::PhysicalDisk),
            Build::PhysicalDisks => check_physical_disk(&known, facts)?,
        }
    }
    Ok(known)
}

/// A disk about which every query was answered, and no two answers disagree.
struct Known {
    identity: Identity,
    model: Option<String>,
    /// Whether any of the backing files has a parent.
    has_parent: bool,
    /// Whether a partition belongs to a storage pool or to a dynamic disk. A volume on one can lie
    /// on this disk too, and Windows does not name it as a disk of a volume in a pool.
    is_pool_member: bool,
}

/// The partitions of Storage Spaces, of the Logical Disk Manager, which makes dynamic disks, and
/// the types that stand for both in an MBR.
const POOL_PARTITIONS: [PartitionType; 7] = [
    PartitionType::Gpt(0xE75CAF8F_F680_4CEE_AFA3_B001E56EFC2D),
    PartitionType::Gpt(0xE7ADDCB4_DC34_4539_9A76_EBBD07BE6F7E),
    PartitionType::Gpt(0x5808C8AA_7E8F_42E0_85D2_E1E90434CFB3),
    PartitionType::Gpt(0xAF9B60A0_1431_4F62_BC68_3311714A69AD),
    PartitionType::Mbr(0xE7),
    PartitionType::Mbr(0xD7),
    PartitionType::Mbr(0x42),
];

impl Known {
    fn from_answers(disk: &DiskFacts) -> Result<Self, Reason> {
        let number = answer(&disk.number, Query::DiskNumber)?;
        let bus_type = match answer(&disk.bus_type, Query::BusType)? {
            BusType::UNKNOWN => return Err(unanswered(Query::BusType, NoAnswer::Missing)),
            known => known,
        };
        let sizes = answers(&disk.sizes, Query::Size)?;
        let sector_sizes = answers(&disk.sector_sizes, Query::SectorSize)?;
        let serial_number = answer(&disk.serial_number, Query::SerialNumber)?;
        let model = answer(&disk.model, Query::Model)?;
        let disk_guid = answer(&disk.disk_guid, Query::DiskGuid)?;
        let partitions = answer(&disk.partitions, Query::Partitions)?;
        let (backing_files, has_parent) = known_backing_files(disk)?;

        agree(&number, &disk.requested, Query::DiskNumber)?;
        agree(&sizes[0], &sizes[1], Query::Size)?;
        agree(&sector_sizes[0], &sector_sizes[1], Query::SectorSize)?;
        let file_backed = bus_type == BusType::FILE_BACKED_VIRTUAL;
        agree(&file_backed, &!backing_files.is_empty(), Query::BackingFile)?;
        Ok(Self {
            identity: Identity {
                bus_type,
                size: sizes[0],
                sector_size: sector_sizes[0],
                serial_number,
                disk_guid,
                backing_files,
            },
            model,
            has_parent,
            is_pool_member: partitions.iter().any(|it| POOL_PARTITIONS.contains(it)),
        })
    }
}

fn known_backing_files(disk: &DiskFacts) -> Result<(Vec<Entry>, bool), Reason> {
    let mut entries = Vec::new();
    let mut any_parent = false;
    for file in answer(&disk.backing_files, Query::BackingFile)? {
        let BackingFile {
            path,
            identity,
            has_parent,
        } = file;
        let identity = answer(&identity, Query::BackingFileIdentity)?;
        any_parent |= answer(&has_parent, Query::Parent)?;
        entries.push(Entry { path, identity });
    }
    Ok((entries, any_parent))
}

fn answer<T: Clone>(answer: &Answer<T>, query: Query) -> Result<T, Reason> {
    answer.clone().map_err(|why| unanswered(query, why))
}

fn answers<T: Copy>([first, second]: &[Answer<T>; 2], query: Query) -> Result<[T; 2], Reason> {
    Ok([answer(first, query)?, answer(second, query)?])
}

const fn unanswered(query: Query, why: NoAnswer) -> Reason {
    Reason::Unanswered { query, why }
}

fn agree<T: PartialEq>(first: &T, second: &T, query: Query) -> Result<(), Reason> {
    if first == second {
        Ok(())
    } else {
        Err(Reason::Disagreement { query })
    }
}

/// BR-01, after the bus type.
fn check_virtual_disk(known: &Known, facts: &Facts) -> Result<(), Reason> {
    let [backing_file] = known.identity.backing_files.as_slice() else {
        let count = known.identity.backing_files.len();
        return Err(Reason::BackingFiles { count });
    };
    if known.has_parent {
        return Err(Reason::DifferencingDisk);
    }
    if !facts.ledger.contains(backing_file) {
        return Err(Reason::NotInLedger);
    }
    check_places(known, facts)
}

/// BR-03, after what the program was built for.
fn check_physical_disk(known: &Known, facts: &Facts) -> Result<(), Reason> {
    if answer(&facts.marker, Query::Marker)? {
        return Err(Reason::Marker);
    }
    check_places(known, facts)?;
    let Some(Confirmed { typed, identity }) = &facts.confirmed else {
        return Err(Reason::NotConfirmed);
    };
    if !names_the_disk(typed, known) {
        return Err(Reason::NotConfirmed);
    }
    if *identity != known.identity {
        return Err(Reason::IdentityChanged);
    }
    Ok(())
}

/// BR-02.
fn check_places(known: &Known, facts: &Facts) -> Result<(), Reason> {
    // Whatever is on the pool may be protected.
    if known.is_pool_member {
        return Err(Reason::PoolMember);
    }
    let Places {
        windows,
        boot,
        page_files,
        repository,
        source,
    } = &facts.places;
    let places = [
        (Place::Windows, windows),
        (Place::Boot, boot),
        (Place::PageFile, page_files),
        (Place::Repository, repository),
        (Place::Source, source),
    ];
    for (place, disks) in places {
        match disks {
            Ok(disks) if disks.contains(&facts.disk.requested) => {
                return Err(Reason::Protected(place));
            }
            Ok(_) => {}
            Err(why) => return Err(Reason::PlaceUnknown { place, why: *why }),
        }
    }
    Ok(())
}

fn names_the_disk(typed: &Typed, known: &Known) -> bool {
    let serial_number = not_blank(known.identity.serial_number.as_deref());
    match (typed, serial_number) {
        (Typed::SerialNumber(typed), Some(serial_number)) => typed.trim() == serial_number,
        (Typed::SizeAndModel { size, model }, None) => {
            let same_model = |known| model.trim() == known;
            *size == known.identity.size
                && not_blank(known.model.as_deref()).is_some_and(same_model)
        }
        (Typed::SerialNumber(_), None) | (Typed::SizeAndModel { .. }, Some(_)) => false,
    }
}

/// Some devices answer with spaces instead of nothing, which confirms no disk.
fn not_blank(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests;
