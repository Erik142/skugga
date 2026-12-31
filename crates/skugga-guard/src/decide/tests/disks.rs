//! A disk of the test harness and a physical one, both of which may be written.

use std::path::PathBuf;

use skugga_os::PartitionType;

use crate::facts::{BackingFile, BusType, Confirmed, DiskFacts, Facts, Identity, Places, Typed};
use crate::ledger::{Entry, FileIdentity};

pub const DISK: u32 = 3;
pub const SIZE: u64 = 64 << 20;
pub const NVME: BusType = BusType(17);

pub fn entry(path: &str, file: u128) -> Entry {
    Entry {
        path: PathBuf::from(path),
        identity: FileIdentity { volume: 7, file },
    }
}

pub fn backing_file(entry: Entry) -> BackingFile {
    BackingFile {
        path: entry.path,
        identity: Ok(entry.identity),
        has_parent: Ok(false),
    }
}

/// Meets BR-01. Everything protected is known, and lies on other disks.
pub fn ledger_disk() -> Facts {
    Facts {
        disk: DiskFacts {
            requested: DISK,
            number: Ok(DISK),
            bus_type: Ok(BusType::FILE_BACKED_VIRTUAL),
            sizes: [Ok(SIZE); 2],
            sector_sizes: [Ok(512); 2],
            serial_number: Ok(None),
            model: Ok(Some("Virtual Disk".to_owned())),
            disk_guid: Ok(None),
            // For NTFS.
            partitions: Ok(vec![PartitionType::Mbr(7), PartitionType::Mbr(0)]),
            backing_files: Ok(vec![backing_file(entry("/images/a.vhdx", 1))]),
        },
        ledger: vec![entry("/images/b.vhdx", 2), entry("/images/a.vhdx", 1)],
        places: Places {
            windows: Ok(vec![0]),
            boot: Ok(vec![0]),
            page_files: Ok(vec![0, 1]),
            repository: Ok(vec![2, 4]),
            source: Ok(vec![]),
        },
        marker: Ok(true),
        confirmed: None,
    }
}

pub fn file_backed_identity() -> Identity {
    Identity {
        bus_type: BusType::FILE_BACKED_VIRTUAL,
        size: SIZE,
        sector_size: 512,
        serial_number: None,
        disk_guid: None,
        backing_files: vec![entry("/images/a.vhdx", 1)],
    }
}

pub fn physical_identity() -> Identity {
    Identity {
        bus_type: NVME,
        size: SIZE,
        sector_size: 512,
        serial_number: Some("S-123".to_owned()),
        disk_guid: Some([9; 16]),
        backing_files: vec![],
    }
}

/// Meets BR-03.
pub fn physical_disk() -> Facts {
    let mut facts = ledger_disk();
    facts.disk.bus_type = Ok(NVME);
    facts.disk.serial_number = Ok(Some("S-123".to_owned()));
    facts.disk.model = Ok(Some("Fast 1".to_owned()));
    facts.disk.disk_guid = Ok(Some([9; 16]));
    facts.disk.backing_files = Ok(vec![]);
    facts.ledger = vec![];
    facts.marker = Ok(false);
    facts.confirmed = Some(Confirmed {
        typed: Typed::SerialNumber("S-123".to_owned()),
        identity: physical_identity(),
    });
    facts
}

/// Meets BR-03 without a serial number.
pub fn physical_disk_without_serial_number() -> Facts {
    let mut facts = physical_disk();
    facts.disk.serial_number = Ok(None);
    facts.confirmed = Some(Confirmed {
        typed: typed(SIZE, "Fast 1"),
        identity: Identity {
            serial_number: None,
            ..physical_identity()
        },
    });
    facts
}

pub fn typed(size: u64, model: &str) -> Typed {
    Typed::SizeAndModel {
        size,
        model: model.to_owned(),
    }
}

pub fn confirmed(facts: &mut Facts) -> &mut Confirmed {
    facts.confirmed.as_mut().unwrap()
}

pub fn backing(facts: &mut Facts) -> &mut Vec<BackingFile> {
    facts.disk.backing_files.as_mut().unwrap()
}
