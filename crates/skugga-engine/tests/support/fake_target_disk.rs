//! A disk in memory as the target of a restore. It keeps a record of everything that changes it.

use std::cell::Cell;
use std::io;
use std::rc::Rc;

use skugga_engine::target_disk::{DiskError, TargetDescription, TargetDisk};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Offline,
    Online,
    Write { offset: u64, bytes: Vec<u8> },
    Flush,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The guard says that it is another disk.
    Replaced,
    /// Each write fails.
    Unwritable,
    /// Each read fails.
    Unreadable,
}

pub struct FakeTargetDisk {
    pub bytes: Vec<u8>,
    pub description: TargetDescription,
    /// What succeeded.
    pub events: Vec<Event>,
    pub is_online: bool,
    /// Called once the disk is offline.
    pub after_offline: Box<dyn FnMut()>,
    /// What is wrong with the disk from now on.
    pub fault: Rc<Cell<Option<Fault>>>,
}

pub const REPLACED: &str = "it is another disk";

impl FakeTargetDisk {
    /// An online disk with old content.
    pub fn new(len: usize, sector_size: usize) -> Self {
        Self {
            bytes: vec![0xFF; len],
            description: TargetDescription {
                number: 7,
                model: "fake".into(),
                serial_number: Some("0123".into()),
                len: len as u64,
                sector_size: sector_size as u32,
                was_online: true,
            },
            events: Vec::new(),
            is_online: true,
            after_offline: Box::new(|| {}),
            fault: Rc::default(),
        }
    }

    fn expect_same(&self) -> Result<(), DiskError> {
        match self.fault.get() == Some(Fault::Replaced) {
            true => Err(DiskError::Refused {
                reason: REPLACED.into(),
            }),
            false => Ok(()),
        }
    }

    pub fn is_unchanged(&self) -> bool {
        self.bytes.iter().all(|&byte| byte == 0xFF)
    }
}

/// A test keeps the disk, and lends it to the restore.
impl TargetDisk for &mut FakeTargetDisk {
    fn describe(&self) -> TargetDescription {
        self.description.clone()
    }

    fn take_offline(&mut self) -> Result<(), DiskError> {
        self.expect_same()?;
        self.is_online = false;
        self.events.push(Event::Offline);
        (self.after_offline)();
        Ok(())
    }

    fn bring_online(&mut self) -> Result<(), DiskError> {
        self.expect_same()?;
        self.is_online = true;
        self.events.push(Event::Online);
        Ok(())
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if self.fault.get() == Some(Fault::Unreadable) {
            return Err(io::Error::other("bad sector"));
        }
        let sector_size = self.description.sector_size;
        assert!(offset.is_multiple_of(sector_size.into()), "{offset}");
        assert!(!buf.is_empty() && buf.len().is_multiple_of(sector_size as usize));
        buf.copy_from_slice(&self.bytes[offset as usize..][..buf.len()]);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<(), DiskError> {
        self.expect_same()?;
        if self.fault.get() == Some(Fault::Unwritable) {
            return Err(io::Error::other("bad sector").into());
        }
        assert!(!self.is_online, "a write to an online disk");
        let sector_size = self.description.sector_size;
        assert!(offset.is_multiple_of(sector_size.into()), "{offset}");
        assert!(!bytes.is_empty() && bytes.len().is_multiple_of(sector_size as usize));
        self.bytes[offset as usize..][..bytes.len()].copy_from_slice(bytes);
        let bytes = bytes.to_vec();
        self.events.push(Event::Write { offset, bytes });
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.events.push(Event::Flush);
        Ok(())
    }
}
