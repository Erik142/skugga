//! Open files and locks of a [`FaultStorage`](super::FaultStorage).

use std::io::{self, Write};
use std::time::SystemTime;

use imgtool_format::header::ObjectId;
use imgtool_repo::storage::{LockHandle, ObjectName, ReadFile, TmpFile};

use super::{Faults, Op};

pub(super) struct FaultTmpFile {
    pub(super) inner: Box<dyn TmpFile>,
    pub(super) id: ObjectId,
    pub(super) faults: Faults,
}

impl Write for FaultTmpFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.faults.begin(Op::Write(self.id, buf.len()))?;
        let name = ObjectName::Tmp(self.id);
        let fitting = self.faults.fitting(name, buf)?;
        let written = self.inner.write(&buf[..fitting])?;
        self.faults.wrote(name, &buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl TmpFile for FaultTmpFile {
    /// Flushes only to the operating system, because losses are simulated.
    fn sync(&mut self) -> io::Result<()> {
        self.faults.begin(Op::Sync(self.id))?;
        self.inner.flush()?;
        self.faults.flushed(ObjectName::Tmp(self.id));
        Ok(())
    }
}

pub(super) struct FaultReadFile {
    pub(super) inner: Box<dyn ReadFile>,
    pub(super) name: ObjectName,
    pub(super) faults: Faults,
}

impl ReadFile for FaultReadFile {
    fn size(&self) -> io::Result<u64> {
        self.faults.begin(Op::Size(self.name))?;
        self.inner.size()
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.faults.begin(Op::Read(self.name))?;
        let mut state = self.faults.state();
        state
            .reads
            .push((self.name, offset, offset + buf.len() as u64));
        if state.unreadable == Some(self.name) {
            return Err(io::Error::other("injected fault: unreadable file"));
        }
        self.inner.read_exact_at(offset, buf)
    }
}

pub(super) struct FaultLock {
    pub(super) inner: Box<dyn LockHandle>,
    pub(super) faults: Faults,
}

impl LockHandle for FaultLock {
    fn confirm(&mut self) -> io::Result<()> {
        self.faults.begin(Op::Confirm)?;
        if self.faults.state().confirm_fails {
            return Err(io::Error::other("injected fault: lock lost"));
        }
        self.inner.confirm()
    }

    fn modified(&self) -> io::Result<SystemTime> {
        self.faults.begin(Op::LockModified)?;
        let modified = self.inner.modified()?;
        Ok(self.faults.by_storage_clock(modified))
    }
}
