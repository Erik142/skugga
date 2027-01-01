//! A backup through snapshots of volumes (VSS), step by step. This is the safe side of
//! `shim/shim.h`.

use std::fmt;
use std::ptr::null_mut;

use crate::ffi;

pub use crate::ffi::Id;

/// Why a step failed, as Windows says it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct HResult(pub i32);

impl HResult {
    /// The step took longer than 120 s.
    pub const TIMED_OUT: Self = Self(ffi::TIMED_OUT);
    /// Another snapshot is being created. [`Session::start_set`] may be tried again.
    pub const SNAPSHOT_IN_PROGRESS: Self = Self(ffi::SNAPSHOT_IN_PROGRESS);
    /// The snapshot does not exist (any more).
    pub const SNAPSHOT_NOT_FOUND: Self = Self(ffi::SNAPSHOT_NOT_FOUND);
}

impl From<HResult> for skugga_engine::disk::HResult {
    fn from(result: HResult) -> Self {
        Self(result.0.cast_unsigned())
    }
}

impl fmt::Debug for HResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HResult({:#010x})", self.0)
    }
}

/// A step that VSS was asked for, with the arguments that decide what kind of backup it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    Open {
        /// A `VSS_SNAPSHOT_CONTEXT`.
        context: i32,
        /// A `VSS_BACKUP_TYPE`.
        backup_type: i32,
    },
    GatherMetadata,
    StartSet,
    AddVolume,
    Prepare,
    GatherWriterStatus,
    CreateSnapshots,
    Complete,
}

/// How an application that takes part in the backup is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writer {
    pub class_id: Id,
    /// Cut if it is too long.
    pub name: String,
    /// A `VSS_WRITER_STATE`.
    pub state: i32,
    pub failure: Option<HResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The path of the device, without a backslash at the end.
    pub device: String,
    pub original_volume: String,
}

/// One backup with one set of snapshots. The steps are listed in the order in which VSS wants
/// them.
///
/// Dropping it makes Windows remove the snapshots. If the backup is not complete by then, the
/// writers are told that it failed.
pub struct Session {
    /// Open until it is dropped.
    session: *mut ffi::Session,
    calls: Vec<Call>,
}

// SAFETY: the shim allows that a session moves between threads, as long as it takes one call at a
// time. Every call that reaches the shim borrows the session exclusively.
unsafe impl Send for Session {}

impl Session {
    /// The snapshots will be gone after the session, and applications do not take note of the
    /// backup.
    pub fn open() -> Result<Self, HResult> {
        let mut session = null_mut();
        // SAFETY: `session` is writable.
        check(unsafe {
            ffi::skugga_vss_open(ffi::CONTEXT_BACKUP, ffi::BACKUP_TYPE_COPY, &raw mut session)
        })?;
        let mut opened = Self {
            session,
            calls: Vec::new(),
        };
        let call = opened.kind()?;
        opened.calls.push(call);
        Ok(opened)
    }

    /// Asks the shim what it gave to VSS, which is not taken from what the shim was asked for.
    fn kind(&mut self) -> Result<Call, HResult> {
        let (mut context, mut backup_type) = (-1, -1);
        // SAFETY: the session is open, and borrowed for this call alone. `context` and
        // `backup_type` are writable.
        check(unsafe {
            ffi::skugga_vss_kind(self.session, &raw mut context, &raw mut backup_type)
        })?;
        Ok(Call::Open {
            context,
            backup_type,
        })
    }

    /// The steps so far, also one that failed.
    pub fn calls(&self) -> &[Call] {
        &self.calls
    }

    pub fn gather_metadata(&mut self) -> Result<(), HResult> {
        self.calls.push(Call::GatherMetadata);
        // SAFETY: the session is open, and borrowed for this call alone.
        check(unsafe { ffi::skugga_vss_gather_metadata(self.session) })
    }

    pub fn start_set(&mut self) -> Result<(), HResult> {
        self.calls.push(Call::StartSet);
        // SAFETY: the session is open, and borrowed for this call alone.
        check(unsafe { ffi::skugga_vss_start_set(self.session) })
    }

    /// `volume` is the GUID path of the volume, with a backslash at the end. Returns the id that
    /// its snapshot will have.
    pub fn add_volume(&mut self, volume: &str) -> Result<Id, HResult> {
        self.calls.push(Call::AddVolume);
        let volume: Vec<_> = volume.encode_utf16().collect();
        // A name of this length is refused before it is read.
        let length = u32::try_from(volume.len()).unwrap_or(u32::MAX);
        let mut id = Id { bytes: [0; 16] };
        // SAFETY: the session is open, and borrowed for this call alone. `volume` is readable for
        // `length` units, and `id` is writable.
        check(unsafe {
            ffi::skugga_vss_add_volume(self.session, volume.as_ptr(), length, &raw mut id)
        })?;
        Ok(id)
    }

    pub fn prepare(&mut self) -> Result<(), HResult> {
        self.calls.push(Call::Prepare);
        // SAFETY: the session is open, and borrowed for this call alone.
        check(unsafe { ffi::skugga_vss_prepare(self.session) })
    }

    /// Asks all writers how they are. They can fail before the snapshots and while those are
    /// created.
    pub fn writers(&mut self) -> Result<Vec<Writer>, HResult> {
        self.calls.push(Call::GatherWriterStatus);
        let mut count = 0;
        // SAFETY: the session is open, and borrowed for this call alone. `count` is writable.
        check(unsafe { ffi::skugga_vss_gather_writer_status(self.session, &raw mut count) })?;
        (0..count).map(|index| self.writer(index)).collect()
    }

    fn writer(&mut self, index: u32) -> Result<Writer, HResult> {
        let mut writer = ffi::Writer {
            class_id: Id { bytes: [0; 16] },
            state: 0,
            failure: 0,
            name: NO_TEXT,
        };
        // SAFETY: the session is open, and borrowed for this call alone. `writer` is writable.
        check(unsafe { ffi::skugga_vss_writer(self.session, index, &raw mut writer) })?;
        Ok(Writer {
            class_id: writer.class_id,
            name: text(&writer.name),
            state: writer.state,
            failure: (writer.failure != 0).then_some(HResult(writer.failure)),
        })
    }

    pub fn create_snapshots(&mut self) -> Result<(), HResult> {
        self.calls.push(Call::CreateSnapshots);
        // SAFETY: the session is open, and borrowed for this call alone.
        check(unsafe { ffi::skugga_vss_create_snapshots(self.session) })
    }

    /// Fails with [`HResult::SNAPSHOT_NOT_FOUND`] if the snapshot does not exist (any more).
    pub fn snapshot(&mut self, id: Id) -> Result<Snapshot, HResult> {
        let mut snapshot = ffi::Snapshot {
            device: NO_TEXT,
            original_volume: NO_TEXT,
        };
        // SAFETY: the session is open, and borrowed for this call alone. `id` is readable, and
        // `snapshot` is writable.
        check(unsafe { ffi::skugga_vss_snapshot(self.session, &raw const id, &raw mut snapshot) })?;
        Ok(Snapshot {
            device: text(&snapshot.device),
            original_volume: text(&snapshot.original_volume),
        })
    }

    /// Tells the writers that the backup succeeded. The snapshots stay until the session is
    /// dropped.
    pub fn complete(&mut self) -> Result<(), HResult> {
        self.calls.push(Call::Complete);
        // SAFETY: the session is open, and borrowed for this call alone.
        check(unsafe { ffi::skugga_vss_complete(self.session) })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session is open, and nobody can use it after this.
        unsafe { ffi::skugga_vss_release(&raw mut self.session) };
    }
}

const NO_TEXT: ffi::Text = ffi::Text {
    length: 0,
    units: [0; ffi::TEXT_CAPACITY],
};

pub(crate) fn check(result: i32) -> Result<(), HResult> {
    if result < 0 {
        Err(HResult(result))
    } else {
        Ok(())
    }
}

/// What is not Unicode is replaced.
fn text(text: &ffi::Text) -> String {
    let units = text.units.iter().zip(0..text.length);
    let units: Vec<_> = units.map(|(&unit, _)| unit).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_negative_result_is_a_failure() {
        assert_eq!(check(0), Ok(()));
        // `S_FALSE`.
        assert_eq!(check(1), Ok(()));
        let failure = check(ffi::SNAPSHOT_IN_PROGRESS);
        assert_eq!(failure, Err(HResult::SNAPSHOT_IN_PROGRESS));
        assert_eq!(format!("{failure:?}"), "Err(HResult(0x80042316))");
    }

    #[test]
    fn text_ends_at_its_length() {
        let mut sample = NO_TEXT;
        assert_eq!(text(&sample), "");
        sample.units.fill(u16::from(b'x'));
        sample.units[1] = 0xE5;
        sample.length = 3;
        assert_eq!(text(&sample), "x\u{e5}x");
        // Half a character, and a length that the shim never gives.
        sample.units[1] = 0xD800;
        assert_eq!(text(&sample), "x\u{fffd}x");
        sample.length = u32::MAX;
        assert_eq!(text(&sample).chars().count(), ffi::TEXT_CAPACITY);
    }
}
