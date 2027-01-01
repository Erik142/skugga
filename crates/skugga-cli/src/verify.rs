//! The command `verify`.

use std::fmt::Display;
use std::io::{self, Write};
use std::path::Path;

use skugga_format::header::ObjectId;
use skugga_repo::cancel::CancelToken;
use skugga_repo::verify::{RetireReport, VerifyOptions, VerifyReport};
use skugga_repo::{Error, Repository};

use crate::commands::find_even_damaged;
use crate::failure::{Failure, expect_manifests, reported};
use crate::output::{Results, settle, warn_of_names};
use crate::prune::print_undeleted;
use crate::text::{escape, with_causes};

/// `backups` are the starts of ids; without any, all backups are read.
pub(crate) fn verify(
    out: &mut dyn Write,
    repo: &Path,
    backups: &[String],
    quick: bool,
) -> Result<(), Failure> {
    let repository = Repository::open(repo)?;
    let ids = backups.iter().map(|id| find_even_damaged(&repository, id));
    let options = VerifyOptions {
        backups: ids.collect::<Result<_, _>>()?,
        quick,
    };
    // Ctrl-C ends the process. Nothing was written.
    let report = repository.verify(&options, &CancelToken::default())?;
    let mut out = Results::new(out);
    let causes = print_report(&mut out, report)?;
    if quick {
        writeln!(
            out,
            "content was not checked: --quick does not read the chunks"
        )?;
    }
    let written = out.finish().map_err(Failure::from);
    let verdict = Failure::unless_intact(&causes).and_then(|()| expect_manifests(&repository));
    settle(verdict, written)
}

/// `verify --retire-damaged`. Fails if there is damage, although it is dealt with now, because
/// existing backups may be incomplete.
pub(crate) fn retire(out: &mut dyn Write, repo: &Path) -> Result<(), Failure> {
    let repository = Repository::open(repo)?;
    // Ctrl-C ends the process. Damaged tombstones are only deleted after new ones are written.
    let outcome = repository.retire_damaged_reporting(&CancelToken::default());
    warn_of_names(&mut io::stderr(), &repository);
    let (report, failed) = reported(outcome)?;
    let undeleted = report.undeleted.len();
    let has_written = !report.retired.is_empty() || !report.deleted.is_empty();
    let mut out = Results::new(out);
    let causes = print_retire_report(&mut out, report)?;
    let written = out.finish().map_err(|source| match has_written {
        true => Failure::DoneUnreported {
            done: "damaged packs were retired or damaged tombstones deleted",
            source,
        },
        false => source.into(),
    });
    let verdict = match failed {
        None => Failure::unless_done(&causes, undeleted),
        Some(error) => Failure::after(&causes, error),
    };
    settle(verdict, written)
}

/// Returns what makes the command fail.
fn print_retire_report(
    out: &mut dyn Write,
    report: RetireReport,
) -> io::Result<Vec<skugga_engine::Error>> {
    let causes = print_report(out, report.verified)?;
    for file in &report.deleted {
        writeln!(out, "deleted damaged file: {file}")?;
    }
    print_undeleted(out, &report.undeleted)?;
    for pack in &report.retired {
        writeln!(out, "retired pack: {pack}")?;
    }
    if !report.retired.is_empty() {
        writeln!(
            out,
            "back up again to store what is in the retired packs once more"
        )?;
    }
    Ok(causes)
}

/// Returns the damage.
fn print_report(
    out: &mut dyn Write,
    report: VerifyReport,
) -> io::Result<Vec<skugga_engine::Error>> {
    let mut causes = Vec::new();
    for finding in report.findings {
        if !finding.is_damage {
            warn_of_damage(&finding.object, &finding.error);
            continue;
        }
        print_damage(out, &finding.object, &finding.error, &finding.backups)?;
        causes.push(finding.error.into());
    }
    writeln!(out, "backups checked: {}", report.backups)?;
    writeln!(out, "blobs read: {}", report.blobs_read)?;
    writeln!(out, "bytes read: {}", report.bytes_read)?;
    Ok(causes)
}

/// Damage because of which no checked backup is incomplete.
pub(crate) fn warn_of_damage(object: &dyn Display, error: &Error) {
    let cause = escape(&with_causes(error));
    let line = format!("{object}: {cause}; no checked backup is incomplete because of it");
    let _ = writeln!(io::stderr(), "warning: {line}");
}

/// What an object is called that cannot be used. One of a newer version may be intact.
pub(crate) const fn state(error: &Error) -> &'static str {
    match error {
        Error::Unsupported { .. } => "unsupported",
        _ => "damaged",
    }
}

pub(crate) fn print_damage(
    out: &mut dyn Write,
    object: &dyn Display,
    error: &Error,
    backups: &[ObjectId],
) -> io::Result<()> {
    let state = state(error);
    writeln!(out, "{state}  {object}  {}", escape(&with_causes(error)))?;
    for backup in backups {
        writeln!(out, "affected backup: {backup}")?;
    }
    Ok(())
}
