//! A disk of a running system whose content differs from that of its snapshots, and a provider
//! of snapshots that keeps a record of its steps.

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use skugga_engine::Error;
use skugga_engine::disk::{
    DiskDescription, HResult, SnapshotDevice, SnapshotProvider, SnapshotSession, SnapshotStage,
    SourceDisk, Volume,
};

pub const FAILURE: HResult = HResult(0x8004_2301);

pub struct FakeDisk {
    pub bytes: Vec<u8>,
    pub description: DiskDescription,
    /// Whether the repository is on one of the volumes to store.
    pub holds_repository: bool,
}

impl SourceDisk for FakeDisk {
    fn describe(&self) -> Result<DiskDescription, Error> {
        Ok(self.description.clone())
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        copy(&self.bytes, offset, buf)
    }

    fn expect_outside(&self, volumes: &[Volume], _: &Path) -> Result<(), Error> {
        assert!(!volumes.is_empty());
        match self.holds_repository {
            true => Err(Error::InvalidArgument {
                detail: "the repository is on the source",
            }),
            false => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Step(SnapshotStage),
    /// The session ended while so many devices of its snapshots were open.
    Released {
        open_devices: usize,
    },
}

/// Its snapshots have the given content, whatever is on the disk.
#[derive(Default)]
pub struct FakeSnapshots {
    /// By name of the volume.
    pub contents: Vec<(String, Arc<Vec<u8>>)>,
    pub fails_at: Option<SnapshotStage>,
    /// The position in a snapshot from which on reads fail.
    pub unreadable_from: Option<u64>,
    pub record: Arc<Mutex<Vec<Event>>>,
}

impl FakeSnapshots {
    pub fn events(&self) -> Vec<Event> {
        self.record.lock().unwrap().clone()
    }
}

impl SnapshotProvider for FakeSnapshots {
    fn session(&self) -> Box<dyn SnapshotSession> {
        Box::new(FakeSession {
            contents: self.contents.clone(),
            fails_at: self.fails_at,
            unreadable_from: self.unreadable_from,
            record: Arc::clone(&self.record),
            added: Vec::new(),
            devices: Arc::default(),
        })
    }
}

struct FakeSession {
    contents: Vec<(String, Arc<Vec<u8>>)>,
    fails_at: Option<SnapshotStage>,
    unreadable_from: Option<u64>,
    record: Arc<Mutex<Vec<Event>>>,
    /// Names of the volumes in the set.
    added: Vec<String>,
    /// Each open device has a copy.
    devices: Arc<()>,
}

impl FakeSession {
    fn step(&self, stage: SnapshotStage) -> Result<(), HResult> {
        self.record.lock().unwrap().push(Event::Step(stage));
        match self.fails_at == Some(stage) {
            true => Err(FAILURE),
            false => Ok(()),
        }
    }
}

impl SnapshotSession for FakeSession {
    fn initialize(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::Initialize)
    }

    fn gather_metadata(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::GatherMetadata)
    }

    fn add_volumes(&mut self, volumes: &[Volume]) -> Result<(), HResult> {
        self.added = volumes.iter().map(|volume| volume.name.clone()).collect();
        self.step(SnapshotStage::AddVolumes)
    }

    fn prepare(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::Prepare)
    }

    fn create(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::Create)
    }

    fn open(&mut self, volume: &Volume) -> Result<Box<dyn SnapshotDevice>, HResult> {
        self.step(SnapshotStage::Open)?;
        assert!(self.added.contains(&volume.name), "{volume:?}");
        let mut contents = self.contents.iter();
        let (_, bytes) = contents.find(|(name, _)| *name == volume.name).unwrap();
        Ok(Box::new(FakeDevice {
            bytes: Arc::clone(bytes),
            unreadable_from: self.unreadable_from.unwrap_or(u64::MAX),
            _open: Arc::clone(&self.devices),
        }))
    }

    fn complete(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::Complete)
    }
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        let open_devices = Arc::strong_count(&self.devices) - 1;
        let released = Event::Released { open_devices };
        self.record.lock().unwrap().push(released);
    }
}

struct FakeDevice {
    bytes: Arc<Vec<u8>>,
    unreadable_from: u64,
    _open: Arc<()>,
}

impl SnapshotDevice for FakeDevice {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset + buf.len() as u64 > self.unreadable_from {
            return Err(io::ErrorKind::TimedOut.into());
        }
        copy(&self.bytes, offset, buf)
    }
}

fn copy(bytes: &[u8], offset: u64, buf: &mut [u8]) -> io::Result<()> {
    let bytes = bytes.get(offset as usize..offset as usize + buf.len());
    buf.copy_from_slice(bytes.ok_or(io::ErrorKind::UnexpectedEof)?);
    Ok(())
}
