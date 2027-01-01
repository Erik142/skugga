//! Lets a test act while the snapshots of a backup exist.

use std::sync::Arc;

use skugga_engine::disk::{
    FailedWriter, HResult, SnapshotDevice, SnapshotProvider, SnapshotSession, Volume,
};

/// Called in the thread of the snapshots. The backup waits meanwhile, and fails if this panics.
pub trait Watcher: Send + Sync {
    /// The snapshots of all volumes were created, and that of `volume` is open. The backup has
    /// read nothing yet. Called once for each volume.
    fn created(&self, volume: &Volume);

    /// The backup has read everything, and the snapshots are about to be released.
    fn before_release(&self) {}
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
        Ok(device)
    }

    fn expect_present(&mut self, volume: &Volume) -> Result<(), HResult> {
        self.session.expect_present(volume)
    }

    fn complete(&mut self) -> Result<(), HResult> {
        self.watcher.before_release();
        self.session.complete()
    }
}
