//! A disk in memory as the target of a restore. It keeps a record of everything that changes it, can
//! stop at any point, and can lose what was not flushed.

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
    /// It cannot be taken offline.
    StaysOnline,
    /// It is taken offline, but then does not say so.
    Unconfirmed,
    /// It cannot be brought online.
    StaysOffline,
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
    /// Called with the number of earlier events before each event.
    pub before: Box<dyn FnMut(usize)>,
    /// After this many events, all others fail. A write then still writes its first half, unless it
    /// is one of the first sectors.
    pub stop_after: Option<usize>,
    /// Where something was written since the last flush, and what was there before.
    unflushed: Vec<(usize, Vec<u8>)>,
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
            before: Box::new(|_| {}),
            stop_after: None,
            unflushed: Vec::new(),
        }
    }

    /// As a power failure may do.
    pub fn lose_unflushed(&mut self) {
        for (offset, old) in self.unflushed.drain(..).rev() {
            self.bytes[offset..][..old.len()].copy_from_slice(&old);
        }
    }

    /// At the start of each event.
    fn expect_running(&mut self) -> io::Result<()> {
        (self.before)(self.events.len());
        let has_stopped = self.stop_after.is_some_and(|n| self.events.len() >= n);
        match has_stopped {
            true => Err(io::Error::other("the disk has stopped")),
            false => Ok(()),
        }
    }

    fn expect_not(&self, fault: Fault) -> io::Result<()> {
        match self.fault.get() == Some(fault) {
            true => Err(io::Error::other(format!("{fault:?}"))),
            false => Ok(()),
        }
    }

    fn put(&mut self, offset: usize, bytes: &[u8]) {
        let place = &mut self.bytes[offset..][..bytes.len()];
        self.unflushed.push((offset, place.to_vec()));
        place.copy_from_slice(bytes);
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
        self.expect_running()?;
        self.expect_not(Fault::StaysOnline)?;
        let confirmed = self.expect_not(Fault::Unconfirmed);
        self.is_online = false;
        self.events.push(Event::Offline);
        (self.after_offline)();
        Ok(confirmed?)
    }

    fn bring_online(&mut self) -> Result<(), DiskError> {
        self.expect_same()?;
        // Nothing changes then.
        if self.is_online {
            return Ok(());
        }
        self.expect_running()?;
        self.expect_not(Fault::StaysOffline)?;
        self.is_online = true;
        self.events.push(Event::Online);
        Ok(())
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.expect_not(Fault::Unreadable)?;
        let sector_size = self.description.sector_size;
        assert!(offset.is_multiple_of(sector_size.into()), "{offset}");
        assert!(!buf.is_empty() && buf.len().is_multiple_of(sector_size as usize));
        buf.copy_from_slice(&self.bytes[offset as usize..][..buf.len()]);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, bytes: &[u8]) -> Result<(), DiskError> {
        self.expect_same()?;
        self.expect_not(Fault::Unwritable)?;
        assert!(!self.is_online, "a write to an online disk");
        let sector_size = self.description.sector_size;
        assert!(offset.is_multiple_of(sector_size.into()), "{offset}");
        assert!(!bytes.is_empty() && bytes.len().is_multiple_of(sector_size as usize));
        let running = self.expect_running();
        if running.is_err() && offset > 0 {
            let half = (bytes.len() / 2).next_multiple_of(sector_size as usize);
            self.put(offset as usize, &bytes[..half]);
        }
        running?;
        self.put(offset as usize, bytes);
        let bytes = bytes.to_vec();
        self.events.push(Event::Write { offset, bytes });
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.expect_running()?;
        self.unflushed.clear();
        self.events.push(Event::Flush);
        Ok(())
    }
}
