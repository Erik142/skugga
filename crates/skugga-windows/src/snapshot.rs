//! Snapshots (VSS) for a backup. The engine decides about the order of the steps, their time limits
//! and what is tried again.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use skugga_engine::disk::{
    BitmapPiece, FailedWriter, HResult, SnapshotDevice, SnapshotProvider, SnapshotSession, Volume,
    VolumeState,
};

use crate::answers;
use crate::device::{Device, Devices};
use crate::vss::{self, Call, Id, Session};

/// Takes the snapshots of volumes that a [`WindowsDisk`](crate::WindowsDisk) has named. A clone
/// knows the same calls and ids.
#[derive(Clone)]
pub struct VssSnapshots {
    devices: Devices,
    calls: Calls,
    ids: Ids,
}

/// The steps of all sessions that were released.
type Calls = Arc<Mutex<Vec<Call>>>;
/// The ids of the snapshots of all sessions.
type Ids = Arc<Mutex<Vec<Id>>>;

impl VssSnapshots {
    pub fn new(devices: &Devices) -> Self {
        Self {
            devices: devices.clone(),
            calls: Calls::default(),
            ids: Ids::default(),
        }
    }

    /// What VSS was asked for by the sessions that were released, one session after the other.
    pub fn calls(&self) -> Vec<Call> {
        let calls = self.calls.lock();
        calls.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The id of every snapshot that was asked for, the newest last. It may be gone already.
    pub fn ids(&self) -> Vec<Id> {
        let ids = self.ids.lock();
        ids.unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl SnapshotProvider for VssSnapshots {
    fn session(&self) -> Box<dyn SnapshotSession> {
        Box::new(VssSession {
            devices: self.devices.clone(),
            session: None,
            snapshots: Vec::new(),
            calls: Arc::clone(&self.calls),
            ids: Arc::clone(&self.ids),
        })
    }
}

/// Windows removes the snapshots when `session` is dropped.
struct VssSession {
    devices: Devices,
    /// Open from the first step on.
    session: Option<Session>,
    /// The name of each volume that was added, and the id of its snapshot.
    snapshots: Vec<(String, Id)>,
    /// Gets the steps of `session` at the end.
    calls: Calls,
    /// Gets each id at once.
    ids: Ids,
}

impl Drop for VssSession {
    fn drop(&mut self) {
        if let Some(session) = &self.session {
            let calls = self.calls.lock();
            let mut calls = calls.unwrap_or_else(PoisonError::into_inner);
            calls.extend_from_slice(session.calls());
        }
    }
}

impl VssSession {
    fn session(&mut self) -> &mut Session {
        let session = self.session.as_mut();
        session.expect("no step comes before `initialize`, or after it failed")
    }

    /// Fails if the snapshot is gone.
    fn snapshot(&mut self, volume: &Volume) -> Result<vss::Snapshot, HResult> {
        let found = self.snapshots.iter().find(|(name, _)| *name == volume.name);
        let (_, id) = *found.ok_or(HResult::SNAPSHOT_NOT_FOUND)?;
        Ok(self.session().snapshot(id)?)
    }
}

impl SnapshotSession for VssSession {
    fn initialize(&mut self) -> Result<(), HResult> {
        self.session = Some(Session::open()?);
        Ok(())
    }

    fn gather_metadata(&mut self) -> Result<(), HResult> {
        Ok(self.session().gather_metadata()?)
    }

    fn start_set(&mut self) -> Result<(), HResult> {
        Ok(self.session().start_set()?)
    }

    fn add_volumes(&mut self, volumes: &[Volume]) -> Result<(), HResult> {
        for volume in volumes {
            let id = self.session().add_volume(&volume.name)?;
            self.snapshots.push((volume.name.clone(), id));
            let ids = self.ids.lock();
            ids.unwrap_or_else(PoisonError::into_inner).push(id);
        }
        Ok(())
    }

    fn prepare(&mut self) -> Result<(), HResult> {
        Ok(self.session().prepare()?)
    }

    fn failed_writers(&mut self) -> Result<Vec<FailedWriter>, HResult> {
        let mut writers = self.session().writers()?;
        writers.retain(|it| !answers::is_writer_well(it.state, it.failure.is_some()));
        let failed = writers.into_iter().map(|writer| FailedWriter {
            class_id: writer.class_id.bytes,
            name: writer.name,
            // The engine replaces 0.
            code: writer.failure.map_or(HResult(0), HResult::from),
        });
        Ok(failed.collect())
    }

    fn create(&mut self) -> Result<(), HResult> {
        Ok(self.session().create_snapshots()?)
    }

    fn open(&mut self, volume: &Volume) -> Result<Box<dyn SnapshotDevice>, HResult> {
        let snapshot = self.snapshot(volume)?;
        let opened = OpenSnapshot::new(&self.devices, &snapshot.device);
        let opened = opened.map_err(|error| answers::hresult(&error))?;
        Ok(Box::new(opened))
    }

    fn expect_present(&mut self, volume: &Volume) -> Result<(), HResult> {
        self.snapshot(volume).map(drop)
    }

    fn complete(&mut self) -> Result<(), HResult> {
        Ok(self.session().complete()?)
    }
}

struct OpenSnapshot {
    device: Device,
    size: u64,
}

impl OpenSnapshot {
    fn new(devices: &Devices, path: &str) -> io::Result<Self> {
        let device = devices.snapshot(path)?;
        let size = skugga_os::volume_length(&device.handle())?;
        Ok(Self { device, size })
    }
}

impl SnapshotDevice for OpenSnapshot {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.device.read_at(offset, buf)
    }

    fn volume_state(&self) -> io::Result<VolumeState> {
        let handle = self.device.handle();
        let volume = skugga_os::ntfs_volume(&handle)?;
        Ok(VolumeState {
            cluster_size: volume.cluster_size,
            cluster_count: volume.cluster_count,
            is_dirty: skugga_os::is_volume_dirty(&handle)?,
        })
    }

    fn bitmap(&self, first_cluster: u64, max_len: usize) -> io::Result<BitmapPiece> {
        let piece = skugga_os::volume_bitmap(&self.device.handle(), first_cluster, max_len)?;
        Ok(BitmapPiece {
            first_cluster: piece.first_cluster,
            clusters_left: piece.clusters_left,
            bits: piece.bits,
        })
    }
}
