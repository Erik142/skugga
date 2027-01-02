//! A [`FakeTargetDisk`] whose reads are recorded too, and that may not keep what it gets.

use std::cell::RefCell;
use std::io;
use std::ops::Range;

use skugga_engine::target_disk::{DiskError, TargetDescription, TargetDisk};
use skugga_repo::cancel::CancelToken;

use crate::fake_target_disk::FakeTargetDisk;

/// What the disk was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Offline,
    Online,
    Write { range: Range<u64>, zeros: bool },
    Flush,
    Read(Range<u64>),
}

/// A fake disk whose reads are recorded too, and that may not keep what it gets.
pub struct Recorded<'a> {
    pub disk: &'a mut FakeTargetDisk,
    pub steps: &'a RefCell<Vec<Step>>,
    /// A byte that changes right after each write that covers it.
    pub spoiled: Option<u64>,
    /// Cancelled at the first read of the offline disk.
    pub cancel_at_read: Option<CancelToken>,
}

impl Recorded<'_> {
    fn record(&self, step: Step) {
        self.steps.borrow_mut().push(step);
    }
}

impl TargetDisk for Recorded<'_> {
    fn describe(&self) -> TargetDescription {
        self.disk.description.clone()
    }

    fn take_offline(&mut self) -> Result<(), DiskError> {
        self.record(Step::Offline);
        self.disk.take_offline()
    }

    fn bring_online(&mut self) -> Result<(), DiskError> {
        self.record(Step::Online);
        self.disk.bring_online()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if let Some(cancel) = &self.cancel_at_read
            && !self.disk.is_online
        {
            cancel.cancel();
        }
        self.record(Step::Read(offset..offset + buf.len() as u64));
        self.disk.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<(), DiskError> {
        let range = offset..offset + bytes.len() as u64;
        let zeros = bytes.iter().all(|&byte| byte == 0);
        self.record(Step::Write {
            range: range.clone(),
            zeros,
        });
        self.disk.write_at(offset, bytes)?;
        if let Some(at) = self.spoiled.filter(|at| range.contains(at)) {
            self.disk.bytes[at as usize] ^= 1;
        }
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.record(Step::Flush);
        self.disk.flush()
    }
}
