//! A disk of a running system whose content differs from that of its snapshots, and a provider
//! of snapshots that keeps a record of its steps.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use skugga_engine::Error;
use skugga_engine::disk::{
    BitmapPiece, DiskDescription, FailedWriter, HResult, SnapshotDevice, SnapshotProvider,
    SnapshotSession, SnapshotStage, SourceDisk, Volume, VolumeState,
};

use crate::ntfs_partition::{Content, NtfsPartition};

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
                detail: "the repository is on the source".into(),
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

/// A read of a snapshot, as the device saw it.
#[derive(Debug, Clone, Copy)]
#[allow(
    dead_code,
    reason = "only some tests that share this file look at them"
)]
pub struct Read {
    pub offset: u64,
    pub len: usize,
    /// Of the buffer in memory.
    pub address: usize,
}

pub type Alter = Arc<dyn Fn(&mut BitmapPiece) -> io::Result<()> + Send + Sync>;

/// What the fake Windows answers about the volume in a snapshot, whatever the snapshot holds.
#[derive(Clone)]
pub struct Answers {
    /// Without it, the query fails.
    pub state: Option<VolumeState>,
    /// Of the whole volume.
    pub bitmap: Vec<u8>,
    /// Changes each piece of the bitmap, or lets its query fail.
    pub alter: Alter,
}

impl Answers {
    /// The truth about a volume.
    pub fn of(partition: &NtfsPartition, content: &Content) -> Self {
        let mut bitmap = vec![0; partition.clusters.div_ceil(8)];
        for cluster in (0..partition.clusters).filter(|&it| content.used[it]) {
            bitmap[cluster / 8] |= 1 << (cluster % 8);
        }
        Self {
            state: Some(VolumeState {
                cluster_size: partition.cluster_size as u32,
                cluster_count: partition.clusters as u64,
                is_dirty: false,
            }),
            bitmap,
            alter: Arc::new(|_| Ok(())),
        }
    }

    fn piece(&self, first_cluster: u64, max_len: usize) -> io::Result<BitmapPiece> {
        let rest = &self.bitmap[first_cluster as usize / 8..];
        let state = self.state.expect("asked before the bitmap");
        let mut piece = BitmapPiece {
            first_cluster,
            clusters_left: state.cluster_count - first_cluster,
            bits: rest[..rest.len().min(max_len)].to_vec(),
        };
        (self.alter)(&mut piece)?;
        Ok(piece)
    }
}

/// Called in each step, which fails if this does.
pub type OnStep = Arc<dyn Fn(SnapshotStage) -> Result<(), HResult> + Send + Sync>;

/// Its snapshots have the given content, whatever is on the disk.
#[derive(Default)]
pub struct FakeSnapshots {
    /// By name of the volume.
    pub contents: Vec<(String, Arc<Vec<u8>>)>,
    /// By name of the volume.
    pub answers: Vec<(String, Answers)>,
    pub fails_at: Option<SnapshotStage>,
    pub on_step: Option<OnStep>,
    /// The answers to the questions about failed writers, in turn. After them, none failed.
    pub failed_writers: Arc<Mutex<VecDeque<Vec<FailedWriter>>>>,
    /// The position in a snapshot from which on reads fail.
    pub unreadable_from: Option<u64>,
    pub record: Arc<Mutex<Vec<Event>>>,
    pub reads: Arc<Mutex<Vec<Read>>>,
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
            answers: self.answers.clone(),
            fails_at: self.fails_at,
            on_step: self.on_step.clone(),
            failed_writers: Arc::clone(&self.failed_writers),
            unreadable_from: self.unreadable_from,
            record: Arc::clone(&self.record),
            reads: Arc::clone(&self.reads),
            added: Vec::new(),
            devices: Arc::default(),
        })
    }
}

struct FakeSession {
    contents: Vec<(String, Arc<Vec<u8>>)>,
    answers: Vec<(String, Answers)>,
    fails_at: Option<SnapshotStage>,
    on_step: Option<OnStep>,
    failed_writers: Arc<Mutex<VecDeque<Vec<FailedWriter>>>>,
    unreadable_from: Option<u64>,
    record: Arc<Mutex<Vec<Event>>>,
    reads: Arc<Mutex<Vec<Read>>>,
    /// Names of the volumes in the set.
    added: Vec<String>,
    /// Each open device has a copy.
    devices: Arc<()>,
}

impl FakeSession {
    fn step(&self, stage: SnapshotStage) -> Result<(), HResult> {
        self.record.lock().unwrap().push(Event::Step(stage));
        if self.fails_at == Some(stage) {
            return Err(FAILURE);
        }
        self.on_step
            .as_ref()
            .map_or(Ok(()), |on_step| on_step(stage))
    }
}

impl SnapshotSession for FakeSession {
    fn initialize(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::Initialize)
    }

    fn gather_metadata(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::GatherMetadata)
    }

    fn start_set(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::StartSet)
    }

    fn add_volumes(&mut self, volumes: &[Volume]) -> Result<(), HResult> {
        self.added = volumes.iter().map(|volume| volume.name.clone()).collect();
        self.step(SnapshotStage::AddVolumes)
    }

    fn prepare(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::Prepare)
    }

    fn failed_writers(&mut self) -> Result<Vec<FailedWriter>, HResult> {
        self.step(SnapshotStage::WriterStatus)?;
        let answer = self.failed_writers.lock().unwrap().pop_front();
        Ok(answer.unwrap_or_default())
    }

    fn create(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::Create)
    }

    fn open(&mut self, volume: &Volume) -> Result<Box<dyn SnapshotDevice>, HResult> {
        self.step(SnapshotStage::Open)?;
        assert!(self.added.contains(&volume.name), "{volume:?}");
        Ok(Box::new(FakeDevice {
            bytes: find(&self.contents, &volume.name),
            answers: find(&self.answers, &volume.name),
            unreadable_from: self.unreadable_from.unwrap_or(u64::MAX),
            _open: Arc::clone(&self.devices),
            record: Arc::clone(&self.record),
            reads: Arc::clone(&self.reads),
        }))
    }

    fn expect_present(&mut self, volume: &Volume) -> Result<(), HResult> {
        assert!(self.added.contains(&volume.name), "{volume:?}");
        self.step(SnapshotStage::StillExists)
    }

    fn complete(&mut self) -> Result<(), HResult> {
        self.step(SnapshotStage::Complete)
    }
}

impl Drop for FakeSession {
    /// Takes a moment, for which the backup has to wait.
    fn drop(&mut self) {
        let open_devices = Arc::strong_count(&self.devices) - 1;
        thread::sleep(Duration::from_millis(20));
        let released = Event::Released { open_devices };
        self.record.lock().unwrap().push(released);
    }
}

fn find<T: Clone>(by_name: &[(String, T)], name: &str) -> T {
    let found = by_name.iter().find(|(it, _)| it == name);
    found.unwrap().1.clone()
}

struct FakeDevice {
    bytes: Arc<Vec<u8>>,
    answers: Answers,
    unreadable_from: u64,
    _open: Arc<()>,
    record: Arc<Mutex<Vec<Event>>>,
    reads: Arc<Mutex<Vec<Read>>>,
}

impl SnapshotDevice for FakeDevice {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.reads.lock().unwrap().push(Read {
            offset,
            len: buf.len(),
            address: buf.as_ptr().addr(),
        });
        // Nothing is read after the backup has checked that the snapshot is still there.
        let check = Event::Step(SnapshotStage::StillExists);
        let record = self.record.lock().unwrap();
        let mut session = record
            .iter()
            .rev()
            .take_while(|it| !matches!(it, Event::Released { .. }));
        assert!(!session.any(|it| *it == check));
        drop(record);
        if offset + buf.len() as u64 > self.unreadable_from {
            return Err(io::ErrorKind::TimedOut.into());
        }
        copy(&self.bytes, offset, buf)
    }

    fn volume_state(&self) -> io::Result<VolumeState> {
        self.answers.state.ok_or(io::ErrorKind::TimedOut.into())
    }

    fn bitmap(&self, first_cluster: u64, max_len: usize) -> io::Result<BitmapPiece> {
        self.answers.piece(first_cluster, max_len)
    }
}

fn copy(bytes: &[u8], offset: u64, buf: &mut [u8]) -> io::Result<()> {
    let bytes = bytes.get(offset as usize..offset as usize + buf.len());
    buf.copy_from_slice(bytes.ok_or(io::ErrorKind::UnexpectedEof)?);
    Ok(())
}
