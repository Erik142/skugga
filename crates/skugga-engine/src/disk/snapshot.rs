//! The steps of a snapshot, in their order.

use super::source::Part;
use super::{HResult, SnapshotProvider, SnapshotSession, SnapshotStage, Volume};
use crate::Error;

/// A set of snapshots that exists. It is released on drop.
pub(super) struct SnapshotSet {
    session: Box<dyn SnapshotSession>,
}

impl SnapshotSet {
    pub(super) fn create(
        provider: &dyn SnapshotProvider,
        volumes: &[Volume],
    ) -> Result<Self, Error> {
        let mut session = provider.session();
        session
            .initialize()
            .map_err(at(SnapshotStage::Initialize))?;
        let gathered = session.gather_metadata();
        gathered.map_err(at(SnapshotStage::GatherMetadata))?;
        let added = session.add_volumes(volumes);
        added.map_err(at(SnapshotStage::AddVolumes))?;
        session.prepare().map_err(at(SnapshotStage::Prepare))?;
        session.create().map_err(at(SnapshotStage::Create))?;
        Ok(Self { session })
    }

    /// `volumes` are those of [`Self::create`], each with the number of its partition. A
    /// snapshot of another length than its volume is refused (vss-backup BR-05).
    pub(super) fn open(&mut self, volumes: Vec<(u32, Volume)>) -> Result<Vec<Part>, Error> {
        let open = |(partition, volume)| self.open_one(partition, volume);
        volumes.into_iter().map(open).collect()
    }

    fn open_one(&mut self, partition: u32, volume: Volume) -> Result<Part, Error> {
        let device = self.session.open(&volume);
        let device = device.map_err(at(SnapshotStage::Open))?;
        if device.size() != volume.len {
            return Err(Error::UnsupportedPartition {
                partition,
                what: "its snapshot has another length; --exclude leaves it out",
            });
        }
        Ok(Part { device, volume })
    }

    pub(super) fn complete(&mut self) -> Result<(), Error> {
        self.session.complete().map_err(at(SnapshotStage::Complete))
    }
}

/// For `map_err`.
const fn at(stage: SnapshotStage) -> impl FnOnce(HResult) -> Error {
    move |code| Error::Snapshot { stage, code }
}
