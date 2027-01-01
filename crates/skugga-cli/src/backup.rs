//! `backup`, of an image or of a disk of this computer.

use std::cell::Cell;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::ArgGroup;
use skugga_engine::backup::{BackupOptions, Control, backup};
use skugga_engine::disk::DiskBackupOptions;
use skugga_engine::image::ImageFile;
use skugga_engine::report::{Report, Warning};
use skugga_format::gpt::SectorSize;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;

use crate::commands::show;
use crate::disks;
use crate::failure::Failure;
use crate::output::{NAMES_NOT_DURABLE, warn_of_names};
use crate::text::escape;

#[derive(Debug, clap::Args)]
#[command(group(ArgGroup::new("source").required(true).args(["image", "disk"])))]
pub(crate) struct BackupArgs {
    /// A regular file with the image of a GPT disk.
    image: Option<PathBuf>,
    /// A disk of this computer instead, by the number that `disks` shows. It can be in use
    /// meanwhile. Only on Windows, and only for administrators.
    #[arg(long, value_name = "NUMBER")]
    disk: Option<u32>,
    #[arg(long)]
    repo: PathBuf,
    /// Shown by `list` [default: the file name of the image, or the model of the disk].
    #[arg(long)]
    label: Option<String>,
    /// Of the image: 512 or 4096; only needed if it cannot be detected.
    #[arg(long, value_parser = sector_size, conflicts_with = "disk")]
    sector_size: Option<u32>,
    /// Partitions of the disk to leave out, by the numbers that `disks` shows, with commas between
    /// them. The backup records them without their content.
    #[arg(
        long,
        value_name = "NUMBERS",
        value_delimiter = ',',
        conflicts_with = "image"
    )]
    exclude: Vec<u32>,
}

fn sector_size(value: &str) -> Result<u32, &'static str> {
    let bytes = value.parse().ok();
    bytes
        .filter(|&bytes| SectorSize::new(bytes).is_some())
        .ok_or("expected 512 or 4096")
}

impl BackupArgs {
    /// What the command was doing, for its error message.
    pub(crate) fn context(&self) -> String {
        let image = self.image.as_ref().map(|it| it.display().to_string());
        let disk = self.disk.map(|it| format!("disk {it}"));
        // There is always one of them.
        let source = image.or(disk).unwrap_or_default();
        format!("cannot back up {source} into {}", self.repo.display())
    }
}

pub(crate) fn back_up(out: &mut dyn Write, args: BackupArgs) -> Result<(), Failure> {
    let shown = Cell::new(None);
    let control = Control {
        progress: &|progress| show(&progress, &shown),
        // Ctrl-C ends the process, which is as safe as a crash (image-backup A-02). Windows then
        // removes the snapshot by itself (vss-backup BR-06).
        cancel: &CancelToken::default(),
    };
    let report = match args.disk {
        Some(disk) => {
            let options = DiskBackupOptions {
                // The engine replaces an empty one.
                label: args.label.unwrap_or_default(),
                exclude: args.exclude,
            };
            disks::back_up(disk, &args.repo, &options, &control)?
        }
        None => {
            let image = args.image.unwrap_or_default();
            let options = BackupOptions {
                label: args.label.unwrap_or_else(|| file_name(&image)),
                sector_size: args.sector_size,
            };
            back_up_image(&image, &args.repo, &options, &control)?
        }
    };
    report.warnings.iter().for_each(warn);
    print_report(out, &report).map_err(|source| Failure::Unreported {
        backup: report.backup_id,
        source,
    })
}

fn file_name(path: &Path) -> String {
    // A path without one is no regular file, so no backup gets this label.
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

fn back_up_image(
    image: &Path,
    repo: &Path,
    options: &BackupOptions,
    control: &Control<'_>,
) -> Result<Report, Failure> {
    let source = ImageFile::open(image)?;
    let repository = Repository::open(repo)?;
    source.expect_outside(repo)?;
    // The report has the warning too, but a failed backup has none.
    let report = backup(&source, &repository, options, control)
        .inspect_err(|_| warn_of_names(&mut io::stderr(), &repository))?;
    Ok(report)
}

pub(crate) fn warn(warning: &Warning) {
    let _ = writeln!(io::stderr(), "warning: {}", escape(&describe(warning)));
}

fn describe(warning: &Warning) -> String {
    match warning {
        Warning::AllSectorsStored { partition, reason } => {
            format!("partition {partition}: free space was stored too: {reason}")
        }
        Warning::ReservedSkipped { partition, len } => format!(
            "partition {partition}: not stored because it is marked as reserved, \
             although it has {len} bytes that may hold data"
        ),
        Warning::PartitionExcluded { partition } => {
            format!("partition {partition}: not stored because it was excluded")
        }
        Warning::StoredDecrypted { partition } => format!(
            "partition {partition}: protected by BitLocker, its content is stored decrypted"
        ),
        Warning::WriterFailed { name, code } => format!(
            "an application failed to prepare for the snapshot, so its files may be stored as a \
             power cut would leave them (code {code}): {name}"
        ),
        Warning::DamagedIndex { file } => {
            format!("{file} is damaged; what only it lists was stored again")
        }
        Warning::UnusableTombstone { file } => format!(
            "{file} is damaged or cannot be read; everything that was reused was read and checked"
        ),
        Warning::NamesNotDurable => NAMES_NOT_DURABLE.to_owned(),
    }
}

fn print_report(out: &mut dyn Write, report: &Report) -> io::Result<()> {
    writeln!(out, "backup: {}", report.backup_id)?;
    writeln!(out, "used bytes: {}", report.used_bytes)?;
    writeln!(out, "new chunks: {}", report.new_chunks)?;
    writeln!(out, "reused chunks: {}", report.reused_chunks)?;
    writeln!(out, "new bytes raw: {}", report.new_raw_bytes)?;
    writeln!(out, "new bytes stored: {}", report.new_stored_bytes)?;
    writeln!(out, "duration: {:.3} s", report.duration.as_secs_f64())?;
    if let Some(time) = report.snapshot_time {
        writeln!(out, "snapshot created after: {:.3} s", time.as_secs_f64())?;
    }
    let outside = report.bytes_outside_partitions;
    writeln!(out, "bytes outside partitions: {outside}")?;
    let reused = report.reused_chunks;
    let is_unusable = |warning: &Warning| matches!(warning, Warning::UnusableTombstone { .. });
    if reused > 0 && !report.warnings.iter().any(is_unusable) {
        // Damage to them goes unnoticed until then.
        writeln!(
            out,
            "reused chunks were not read again: {reused}; `skugga verify` checks them"
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use skugga_engine::disk::HResult;
    use skugga_format::header::ObjectId;

    use super::*;

    #[test]
    fn warnings_of_a_disk_name_the_partition_or_the_writer() {
        let writer = Warning::WriterFailed {
            name: "a\x1b[2J\nb".into(),
            code: HResult(0x8004_23F4),
        };
        for (warning, parts) in [
            (
                Warning::PartitionExcluded { partition: 3 },
                ["partition 3: ", "excluded"],
            ),
            (
                Warning::StoredDecrypted { partition: 2 },
                ["partition 2: ", "stored decrypted"],
            ),
            (writer, ["code 0x800423f4", ": a\x1b[2J\nb"]),
        ] {
            let text = describe(&warning);
            assert!(parts.iter().all(|part| text.contains(part)), "{text:?}");
        }
    }

    #[test]
    fn report_says_how_long_the_snapshot_took_if_there_was_one() {
        let report = |snapshot_time| Report {
            backup_id: ObjectId::from_bytes([1; 16]),
            used_bytes: 0,
            new_chunks: 0,
            reused_chunks: 0,
            new_raw_bytes: 0,
            new_stored_bytes: 0,
            duration: Duration::ZERO,
            snapshot_time,
            bytes_outside_partitions: 0,
            warnings: Vec::new(),
        };
        let line = "snapshot created after: 8.250 s\n";
        for (time, is_printed) in [(Some(Duration::from_millis(8250)), true), (None, false)] {
            let mut out = Vec::new();
            print_report(&mut out, &report(time)).unwrap();
            let out = String::from_utf8(out).unwrap();
            assert_eq!(out.contains(line), is_printed, "{out}");
            assert_eq!(out.contains("snapshot"), is_printed, "{out}");
        }
    }
}
