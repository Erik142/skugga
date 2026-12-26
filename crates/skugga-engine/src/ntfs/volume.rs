//! The system files of a volume.

use crate::Error;
use crate::ntfs::boot::Geometry;
use crate::ntfs::logfile;
use crate::ntfs::record::{Content, FileRecord};
use crate::source::{BlockSource, read_range};

/// Numbers of the system files in `$MFT`.
const LOG_FILE_RECORD: u64 = 2;
const VOLUME_RECORD: u64 = 3;
pub(crate) const BITMAP_RECORD: u64 = 6;

/// Flags of the volume.
const DIRTY: u16 = 1;
const CHKDSK_UNDERWAY: u16 = 0x4000;

/// Why the metadata gives no result.
pub(crate) enum Failure {
    /// The volume cannot be trusted, so all of it counts as used.
    Doubt(&'static str),
    Read(Error),
}

impl From<&'static str> for Failure {
    fn from(reason: &'static str) -> Self {
        Self::Doubt(reason)
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Read(error)
    }
}

/// `$MFT` of a volume that was closed cleanly, at least up to the record of `$Bitmap`.
pub(crate) struct Mft {
    geometry: Geometry,
    content: Content,
}

impl Mft {
    pub fn read(source: &dyn BlockSource, geometry: Geometry) -> Result<Self, Failure> {
        let first = FileRecord::parse(read_range(source, geometry.first_record())?)?;
        // The rest of a fragmented `$MFT` may be described elsewhere, but is not needed.
        let content = first.data(geometry)?;
        if !content.holds((BITMAP_RECORD + 1) * geometry.record_size) {
            return Err("the run list of $MFT ends before $Bitmap".into());
        }
        let start = content.runs.runs().first().map(|run| run.start);
        if start != Some(geometry.first_record_clusters().start) {
            return Err("$MFT does not start where the boot sector says".into());
        }
        let mft = Self { geometry, content };
        mft.check_closed(source)?;
        Ok(mft)
    }

    /// Otherwise `$Bitmap` can lack clusters that are in use.
    fn check_closed(&self, source: &dyn BlockSource) -> Result<(), Failure> {
        let volume = self.record(source, VOLUME_RECORD)?;
        check_flags(volume.volume_flags()?)?;
        let log = self.record(source, LOG_FILE_RECORD)?;
        logfile::check_closed(source, &log.whole_data(self.geometry)?)
    }

    /// `number` is at most `BITMAP_RECORD`.
    pub fn record(&self, source: &dyn BlockSource, number: u64) -> Result<FileRecord, Failure> {
        let len = self.geometry.record_size;
        let mut record = vec![0; len as usize];
        self.content.runs.read(source, number * len, &mut record)?;
        Ok(FileRecord::parse(record)?)
    }
}

fn check_flags(flags: u16) -> Result<(), Failure> {
    if flags & DIRTY != 0 {
        return Err("the volume was not closed cleanly: it is marked as dirty".into());
    }
    if flags & CHKDSK_UNDERWAY != 0 {
        return Err("the volume was not closed cleanly: chkdsk is marked as underway".into());
    }
    Ok(())
}
