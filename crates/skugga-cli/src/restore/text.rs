//! What `restore` says about the target and the result. What a disk or a backup says comes last in a
//! line, because it may contain anything.

use std::io::{self, Write};

use skugga_engine::report::{RestoreReport, UnreadablePartition};
use skugga_engine::restore::{Found, FoundPartition, MbrPartition, TargetNotice};
use skugga_engine::target_disk::TargetDescription;
use skugga_format::header::ObjectId;

use crate::text::escape;

/// Describes a disk before it is overwritten (disk-restore FR-16).
pub(super) fn print_notice(err: &mut dyn Write, notice: &TargetNotice) -> io::Result<()> {
    let TargetNotice { disk, found } = notice;
    let TargetDescription {
        number,
        model,
        serial_number,
        len,
        sector_size,
        was_online,
    } = disk;
    let offline = if *was_online { "" } else { ", offline" };
    writeln!(
        err,
        "to be overwritten: disk {number}, {len} bytes, {sector_size} bytes per sector{offline}"
    )?;
    writeln!(err, "  model: {}", escape(model))?;
    let serial_number = serial_number.as_deref().unwrap_or_default();
    writeln!(err, "  serial number: {}", escape(serial_number))?;
    writeln!(err, "  found: {found}")?;
    print_found(err, found)
}

fn print_found(err: &mut dyn Write, found: &Found) -> io::Result<()> {
    let guid = match found {
        Found::Gpt {
            has_guid_of_backup,
            partitions,
        } => {
            for FoundPartition { number, len, name } in partitions {
                writeln!(err, "  partition {number}: {len} bytes: {}", escape(name))?;
            }
            match has_guid_of_backup {
                true => "the one that the backup records",
                false => "another one than the backup records",
            }
        }
        Found::Mbr { partitions } => {
            for MbrPartition { number, kind, len } in partitions {
                let extended = match kind {
                    0x05 | 0x0F | 0x85 => ", extended, the partitions in it are not listed",
                    _ => "",
                };
                writeln!(
                    err,
                    "  partition {number}: {len} bytes, type 0x{kind:02x}{extended}"
                )?;
            }
            "none"
        }
        // What was found says why there are no partitions to list.
        Found::UnsupportedGpt { .. } | Found::DamagedGpt { .. } => "not known",
        Found::FileSystem | Found::NoTable => "none",
    };
    writeln!(err, "  disk GUID: {guid}")
}

pub(super) fn warn_of_unreadable(err: &mut dyn Write, partitions: &[UnreadablePartition]) {
    for partition in partitions {
        let UnreadablePartition {
            number,
            name,
            bytes,
        } = partition;
        let _ = writeln!(
            err,
            "warning: partition {number}: {bytes} bytes could not be read when the backup was \
             made and are zeros now: {}",
            escape(name)
        );
    }
}

/// `disk` is the number of the target, if that is a disk.
pub(super) fn print_report(
    out: &mut dyn Write,
    backup: &ObjectId,
    report: &RestoreReport,
    disk: Option<u32>,
) -> io::Result<()> {
    writeln!(out, "restored: {backup}")?;
    writeln!(out, "bytes written: {}", report.written_bytes)?;
    if disk.is_some() {
        let read_back = if report.read_back { "yes" } else { "no" };
        writeln!(out, "read back: {read_back}")?;
    }
    writeln!(out, "duration: {:.3} s", report.duration.as_secs_f64())?;
    let content = match disk {
        Some(disk) => {
            print_what_to_do(out, report, disk)?;
            ""
        }
        None => " and reads as zeros",
    };
    for partition in &report.unstored {
        let (number, name) = (partition.number, escape(&partition.name));
        writeln!(
            out,
            "partition {number} was recorded without content{content}: {name}"
        )?;
    }
    Ok(())
}

/// The statements of disk-restore BR-03 that apply, without the names of the partitions.
fn print_what_to_do(out: &mut dyn Write, report: &RestoreReport, disk: u32) -> io::Result<()> {
    writeln!(
        out,
        "disk {disk} is offline; to use it, bring it online in Disk Management of Windows"
    )?;
    writeln!(
        out,
        "if the original disk is attached to the same Windows, disconnect one of the two disks \
         first, because Windows changes the identity of a duplicate"
    )?;
    let unstored = match report.unstored[..] {
        [] => "",
        _ => ", and partitions without content,",
    };
    writeln!(
        out,
        "space that was unused in the backup{unstored} can still hold old data of disk {disk}"
    )?;
    if report.bitlocker {
        writeln!(
            out,
            "the restored content is unencrypted, although BitLocker protected the original"
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
