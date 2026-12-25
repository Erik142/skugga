//! An image file with a record of all operations, which can stop or run out of space.

use std::io::{self, ErrorKind};
use std::path::Path;

use imgtool_engine::Error;
use imgtool_engine::error::TargetOp;
use imgtool_engine::target::{BlockTarget, DiskGeometry};
use imgtool_engine::target_file::TargetFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Prepare,
    Write { offset: u64, len: usize },
    Flush,
}

pub struct FaultTarget {
    inner: TargetFile,
    /// The operations that succeeded.
    pub log: Vec<Operation>,
    /// All operations after this many fail. A write then still writes its first half.
    pub stop_after: Option<usize>,
    /// How many more bytes can be written. A write that needs more writes these.
    pub room: Option<usize>,
}

impl FaultTarget {
    pub fn new(inner: TargetFile) -> Self {
        Self {
            inner,
            log: Vec::new(),
            stop_after: None,
            room: None,
        }
    }

    fn has_stopped(&self) -> bool {
        self.stop_after.is_some_and(|n| self.log.len() >= n)
    }

    fn check(&self) -> io::Result<()> {
        if self.has_stopped() {
            return Err(io::Error::other("injected fault: target stopped"));
        }
        Ok(())
    }
}

impl BlockTarget for FaultTarget {
    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        self.inner.expect_outside(repository)
    }

    fn prepare(&mut self, disk: DiskGeometry) -> Result<(), Error> {
        let op = TargetOp::Discard;
        let failed = |source| Error::Target { op, source };
        self.check().map_err(failed)?;
        self.inner.prepare(disk)?;
        self.log.push(Operation::Prepare);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> io::Result<()> {
        let len = bytes.len();
        let fitting = match self.room {
            _ if self.has_stopped() => len / 2,
            Some(room) => len.min(room),
            None => len,
        };
        self.inner.write_at(offset, &bytes[..fitting])?;
        self.check()?;
        self.room = self.room.map(|room| room - fitting);
        if fitting < len {
            return Err(ErrorKind::StorageFull.into());
        }
        self.log.push(Operation::Write { offset, len });
        Ok(())
    }

    fn write_zeros(&mut self, offset: u64, len: u64) -> io::Result<()> {
        self.check()?;
        self.inner.write_zeros(offset, len)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.check()?;
        self.inner.flush()?;
        self.log.push(Operation::Flush);
        Ok(())
    }
}
