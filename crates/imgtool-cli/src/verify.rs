//! The command `verify`.

use std::io::{self, Write};
use std::path::Path;

use imgtool_repo::Repository;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::verify::{VerifyOptions, VerifyReport};

use crate::commands::find_even_damaged;
use crate::failure::Failure;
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
    let result = print_report(out, report);
    if quick {
        writeln!(
            out,
            "content was not checked: --quick does not read the chunks"
        )?;
    }
    result
}

/// Fails if there is damage.
fn print_report(out: &mut dyn Write, report: VerifyReport) -> Result<(), Failure> {
    let mut causes = Vec::new();
    for finding in report.findings {
        let object = finding.object;
        let cause = escape(&with_causes(&finding.error));
        if !finding.is_damage {
            let line = format!("{object}: {cause}; no checked backup is incomplete because of it");
            let _ = writeln!(io::stderr(), "warning: {line}");
            continue;
        }
        writeln!(out, "damaged  {object}  {cause}")?;
        for backup in finding.backups {
            writeln!(out, "affected backup: {backup}")?;
        }
        causes.push(finding.error.into());
    }
    writeln!(out, "backups checked: {}", report.backups)?;
    writeln!(out, "blobs read: {}", report.blobs_read)?;
    writeln!(out, "bytes read: {}", report.bytes_read)?;
    Failure::unless_intact(&causes)
}
