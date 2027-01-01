//! How a disk is listed. What the disk or its partition table says comes last in a line, because it
//! may contain anything.

use std::io::{self, Write};

use skugga_engine::Error;
use skugga_engine::disk::{BitLocker, DiskDescription, DiskPartition};

use crate::text::{escape, with_causes};

pub(super) struct ListedDisk {
    pub(super) number: u32,
    /// As the disk states it.
    pub(super) serial_number: Option<String>,
    pub(super) description: DiskDescription,
    /// Each with the name of its file system, if Windows knows it.
    pub(super) partitions: Result<Vec<(DiskPartition, Option<String>)>, Error>,
}

pub(super) fn print(out: &mut dyn Write, disk: &ListedDisk) -> io::Result<()> {
    let ListedDisk {
        number,
        serial_number,
        description,
        partitions,
    } = disk;
    let offline = if description.is_online {
        ""
    } else {
        ", offline"
    };
    let (size, sector_size) = (description.size, description.logical_sector_size);
    writeln!(
        out,
        "disk {number}: {size} bytes, {sector_size} bytes per sector{offline}"
    )?;
    writeln!(out, "  model: {}", escape(&description.model))?;
    let serial_number = serial_number.as_deref().unwrap_or_default();
    writeln!(out, "  serial number: {}", escape(serial_number))?;
    match partitions {
        Ok(partitions) => partitions
            .iter()
            .try_for_each(|(partition, name)| print_partition(out, partition, name.as_deref())),
        // For example an MBR disk, which no backup accepts.
        Err(error) => writeln!(out, "  partitions: {}", escape(&with_causes(error))),
    }
}

fn print_partition(
    out: &mut dyn Write,
    partition: &DiskPartition,
    file_system: Option<&str>,
) -> io::Result<()> {
    let DiskPartition {
        number, len, name, ..
    } = partition;
    let content = match &partition.volume {
        Some(volume) => {
            let file_system = escape(file_system.unwrap_or("unknown file system"));
            format!("{file_system}, BitLocker {}", state(volume.bitlocker))
        }
        None => "no volume".to_owned(),
    };
    let name = escape(name);
    writeln!(out, "  partition {number}: {len} bytes, {content}: {name}")
}

const fn state(bitlocker: BitLocker) -> &'static str {
    match bitlocker {
        BitLocker::Off => "off",
        BitLocker::Unlocked => "unlocked",
        BitLocker::Locked => "locked",
        BitLocker::Converting => "converting",
    }
}

#[cfg(test)]
mod tests {
    use skugga_engine::disk::Volume;

    use super::*;

    const HOSTILE: &str = "a\x1b[2J\nb\u{202e}";
    const ESCAPED: &str = "a\\u{1b}[2J\\nb\\u{202e}";

    fn partition(number: u32, name: &str, bitlocker: Option<BitLocker>) -> DiskPartition {
        DiskPartition {
            number,
            len: 1000,
            name: name.into(),
            volume: bitlocker.map(|bitlocker| Volume {
                name: "volume".into(),
                offset: 0,
                len: 1000,
                is_ntfs: true,
                bitlocker,
            }),
        }
    }

    fn printed(disk: &ListedDisk) -> String {
        let mut out = Vec::new();
        print(&mut out, disk).unwrap();
        String::from_utf8(out).unwrap()
    }

    fn disk(partitions: Result<Vec<(DiskPartition, Option<String>)>, Error>) -> ListedDisk {
        ListedDisk {
            number: 2,
            serial_number: Some(HOSTILE.into()),
            description: DiskDescription {
                size: 5000,
                logical_sector_size: 512,
                physical_sector_size: 4096,
                model: HOSTILE.into(),
                computer_name: "PC".into(),
                is_online: true,
                volumes: Vec::new(),
            },
            partitions,
        }
    }

    #[test]
    fn disk_is_listed_with_all_partitions_and_escaped_text() {
        let partitions = [
            (partition(1, "reserved", None), None),
            (partition(2, HOSTILE, Some(BitLocker::Off)), Some(HOSTILE)),
            (partition(3, "", Some(BitLocker::Locked)), None),
            (partition(5, "d", Some(BitLocker::Unlocked)), Some("NTFS")),
            (partition(6, "e", Some(BitLocker::Converting)), Some("NTFS")),
        ];
        let partitions = partitions.map(|(partition, name)| (partition, name.map(str::to_owned)));

        let printed = printed(&disk(Ok(partitions.into())));

        let expected = format!(
            "disk 2: 5000 bytes, 512 bytes per sector\n\
            \x20 model: {ESCAPED}\n\
            \x20 serial number: {ESCAPED}\n\
            \x20 partition 1: 1000 bytes, no volume: reserved\n\
            \x20 partition 2: 1000 bytes, {ESCAPED}, BitLocker off: {ESCAPED}\n\
            \x20 partition 3: 1000 bytes, unknown file system, BitLocker locked: \n\
            \x20 partition 5: 1000 bytes, NTFS, BitLocker unlocked: d\n\
            \x20 partition 6: 1000 bytes, NTFS, BitLocker converting: e\n"
        );
        assert_eq!(printed, expected);
    }

    #[test]
    fn disk_without_a_usable_table_is_still_listed() {
        let what = "an MBR disk";
        let mut disk = disk(Err(Error::Unsupported { what }));
        disk.description.is_online = false;
        disk.serial_number = None;

        let printed = printed(&disk);

        let lines: Vec<_> = printed.lines().collect();
        assert_eq!(
            lines[0],
            "disk 2: 5000 bytes, 512 bytes per sector, offline"
        );
        assert_eq!(lines[2], "  serial number: ");
        assert!(lines[3].starts_with("  partitions: ") && lines[3].ends_with(what));
        assert_eq!(lines.len(), 4, "{printed}");
    }
}
