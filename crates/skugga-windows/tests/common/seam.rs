//! Lets a test act while the snapshots of a backup exist.

use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use skugga_engine::disk::{
    BitmapPiece, FailedWriter, HResult, SnapshotDevice, SnapshotProvider, SnapshotSession, Volume,
    VolumeState,
};

/// What a snapshot has just returned to the backup.
pub struct Read<'a> {
    pub volume: &'a Volume,
    /// To ask once more, with the handles of the backup.
    pub device: &'a dyn SnapshotDevice,
    /// In the volume.
    pub offset: u64,
    pub bytes: &'a [u8],
}

/// Called in the thread of the snapshots, except around a read. The backup waits meanwhile, and
/// fails if this panics.
pub trait Watcher: Send + Sync {
    /// The snapshots of all volumes were created, and that of `volume` is open. The backup has
    /// read nothing yet. Called once for each volume.
    fn created(&self, volume: &Volume);

    /// The backup is about to read `len` bytes at `offset` of a volume, and gets the error if this
    /// returns one. Called by several threads at once.
    fn before_read(&self, _offset: u64, _len: usize) -> io::Result<()> {
        Ok(())
    }

    /// The backup has read a part of a snapshot. Called by several threads at once.
    fn read(&self, _: &Read<'_>) {}

    /// The backup has read everything, and the snapshots are about to be released.
    fn before_release(&self) {}
}

/// How long something may take for which a backup waits, and a test for a backup.
pub const LIMIT: Duration = Duration::from_secs(300);

/// Stops a backup of one volume while the snapshot exists, until the test says go on.
pub struct Pause {
    created: Sender<()>,
    go_on: Mutex<Receiver<()>>,
}

impl Pause {
    /// Also returns what says that the snapshot exists, and what lets the backup go on. If that is
    /// dropped instead, the backup fails.
    pub fn new() -> (Self, Receiver<()>, Sender<()>) {
        let (created, was_created) = mpsc::channel();
        let (go_on, may_go_on) = mpsc::channel();
        let pause = Self {
            created,
            go_on: Mutex::new(may_go_on),
        };
        (pause, was_created, go_on)
    }
}

impl Watcher for Pause {
    fn created(&self, _: &Volume) {
        self.created.send(()).unwrap();
        self.go_on.lock().unwrap().recv_timeout(LIMIT).unwrap();
    }
}

/// The snapshots of another provider.
pub struct WatchedSnapshots<P> {
    pub provider: P,
    pub watcher: Arc<dyn Watcher>,
}

impl<P: SnapshotProvider> SnapshotProvider for WatchedSnapshots<P> {
    fn session(&self) -> Box<dyn SnapshotSession> {
        Box::new(WatchedSession {
            session: self.provider.session(),
            watcher: Arc::clone(&self.watcher),
        })
    }
}

struct WatchedSession {
    session: Box<dyn SnapshotSession>,
    watcher: Arc<dyn Watcher>,
}

impl SnapshotSession for WatchedSession {
    fn initialize(&mut self) -> Result<(), HResult> {
        self.session.initialize()
    }

    fn gather_metadata(&mut self) -> Result<(), HResult> {
        self.session.gather_metadata()
    }

    fn start_set(&mut self) -> Result<(), HResult> {
        self.session.start_set()
    }

    fn add_volumes(&mut self, volumes: &[Volume]) -> Result<(), HResult> {
        self.session.add_volumes(volumes)
    }

    fn prepare(&mut self) -> Result<(), HResult> {
        self.session.prepare()
    }

    fn failed_writers(&mut self) -> Result<Vec<FailedWriter>, HResult> {
        self.session.failed_writers()
    }

    fn create(&mut self) -> Result<(), HResult> {
        self.session.create()
    }

    fn open(&mut self, volume: &Volume) -> Result<Box<dyn SnapshotDevice>, HResult> {
        let device = self.session.open(volume)?;
        self.watcher.created(volume);
        Ok(Box::new(WatchedDevice {
            device,
            volume: volume.clone(),
            watcher: Arc::clone(&self.watcher),
        }))
    }

    fn expect_present(&mut self, volume: &Volume) -> Result<(), HResult> {
        self.session.expect_present(volume)
    }

    fn complete(&mut self) -> Result<(), HResult> {
        self.watcher.before_release();
        self.session.complete()
    }
}

struct WatchedDevice {
    device: Box<dyn SnapshotDevice>,
    volume: Volume,
    watcher: Arc<dyn Watcher>,
}

impl SnapshotDevice for WatchedDevice {
    fn size(&self) -> u64 {
        self.device.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        self.watcher.before_read(offset, buf.len())?;
        self.device.read_at(offset, buf)?;
        self.watcher.read(&Read {
            volume: &self.volume,
            device: &*self.device,
            offset,
            bytes: buf,
        });
        Ok(())
    }

    fn volume_state(&self) -> io::Result<VolumeState> {
        self.device.volume_state()
    }

    fn bitmap(&self, first_cluster: u64, max_len: usize) -> io::Result<BitmapPiece> {
        self.device.bitmap(first_cluster, max_len)
    }
}
