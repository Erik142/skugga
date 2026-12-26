//! Writing results in full, so that a reader that is gone does not hide damage.

use std::io::{self, Write};

use crate::failure::{DAMAGED, Failure};
use crate::text::{escape, with_causes};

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
