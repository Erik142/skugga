//! Writing results in full, so that a reader that is gone does not hide damage.

use std::io::{self, Write};

use skugga_repo::Repository;

use crate::failure::{DAMAGED, Failure};
use crate::text::{escape, with_causes};

/// The text of the warning that [`warn_of_names`] gives.
pub(crate) const NAMES_NOT_DURABLE: &str = "names not durable: the storage does not let \
     directories be flushed, so a power cut can undo what was just done";

/// Warns if a power cut can undo what a command did in the repository. To be called once, also
/// after a failure, because something may have been done before it.
pub(crate) fn warn_of_names(err: &mut dyn Write, repository: &Repository) {
    if repository.lacks_durable_names() {
        let _ = writeln!(err, "warning: {NAMES_NOT_DURABLE}");
    }
}

/// Keeps the first failure to write and drops what follows, so that whoever prints still sees all
/// there is to report.
pub(crate) struct Results<'a> {
    out: &'a mut dyn Write,
    failed: Option<io::Error>,
}

impl<'a> Results<'a> {
    pub(crate) fn new(out: &'a mut dyn Write) -> Self {
        Self { out, failed: None }
    }

    /// Returns the first failure.
    pub(crate) fn finish(self) -> io::Result<()> {
        self.failed.map_or(Ok(()), Err)
    }
}

impl Write for Results<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.failed.is_none() {
            self.failed = self.out.write_all(bytes).err();
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.failed.is_none() {
            self.failed = self.out.flush().err();
        }
        Ok(())
    }
}

/// How a command ends that found `verdict` and could or could not report it. Damage outweighs a
/// report that was not written, because a script must learn of it; why it was not written is then
/// a warning, which may say what was done.
pub(crate) fn settle(
    verdict: Result<(), Failure>,
    written: Result<(), Failure>,
) -> Result<(), Failure> {
    match verdict {
        Err(failure) if failure.exit_code() == DAMAGED => {
            if let Err(unwritten) = written {
                let warning = escape(&with_causes(&unwritten));
                let _ = writeln!(io::stderr(), "warning: {warning}");
            }
            Err(failure)
        }
        verdict => written.and(verdict),
    }
}
