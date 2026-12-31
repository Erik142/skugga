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

    /// `volumes` are those of [`Self::create`].
    pub(super) fn open(&mut self, volumes: Vec<Volume>) -> Result<Vec<Part>, Error> {
        let open = |volume: Volume| {
            let device = self.session.open(&volume);
            Ok(Part {
                device: device.map_err(at(SnapshotStage::Open))?,
                volume,
            })
        };
        volumes.into_iter().map(open).collect()
    }

    pub(super) fn complete(&mut self) -> Result<(), Error> {
        self.session.complete().map_err(at(SnapshotStage::Complete))
    }
}

/// For `map_err`.
const fn at(stage: SnapshotStage) -> impl FnOnce(HResult) -> Error {
    move |code| Error::Snapshot { stage, code }
}
