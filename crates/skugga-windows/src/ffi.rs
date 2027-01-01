//! The C ABI of `shim/shim.h`, which says what each function does. Both sides check the layout.

use std::marker::{PhantomData, PhantomPinned};
use std::mem::offset_of;

/// `VSS_CTX_BACKUP`: Windows removes the snapshots when the session is released.
pub const CONTEXT_BACKUP: i32 = 0;
/// `VSS_BT_COPY`: applications do not take note of the backup.
pub const BACKUP_TYPE_COPY: i32 = 5;

/// `HRESULT_FROM_WIN32(ERROR_TIMEOUT)`: a step took longer than 120 s.
pub const TIMED_OUT: i32 = 0x8007_05B4_u32.cast_signed();
/// `VSS_E_SNAPSHOT_SET_IN_PROGRESS`: another snapshot is being created.
pub const SNAPSHOT_IN_PROGRESS: i32 = 0x8004_2316_u32.cast_signed();
/// `VSS_E_OBJECT_NOT_FOUND`: the snapshot does not exist (any more).
pub const SNAPSHOT_NOT_FOUND: i32 = 0x8004_2308_u32.cast_signed();
/// `WBEM_E_INVALID_NAMESPACE`: this Windows does not have BitLocker.
#[allow(dead_code, reason = "nothing asks about BitLocker yet")]
pub const NO_BITLOCKER: i32 = 0x8004_100E_u32.cast_signed();

pub const TEXT_CAPACITY: usize = 260;

/// A `SkuggaVss`, known by its address only.
#[repr(C)]
pub struct Session {
    _opaque: [u8; 0],
    /// Neither `Send`, `Sync` nor `Unpin`.
    _marker: PhantomData<(*mut u8, PhantomPinned)>,
}

/// A GUID as it is in memory.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id {
    pub bytes: [u8; 16],
}

/// UTF-16, not necessarily valid. Units from `length` on are zero.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Text {
    pub length: u32,
    pub units: [u16; TEXT_CAPACITY],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Snapshot {
    pub device: Text,
    pub original_volume: Text,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Writer {
    pub class_id: Id,
    /// A `VSS_WRITER_STATE`.
    pub state: i32,
    /// 0 unless the writer failed.
    pub failure: i32,
    pub name: Text,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "nothing asks about BitLocker yet")]
pub struct BitLocker {
    pub lock: u32,
    pub protection: u32,
    pub conversion: u32,
}

const _: () = {
    assert!(size_of::<Id>() == 16 && align_of::<Id>() == 1);
    assert!(size_of::<Text>() == 524 && offset_of!(Text, units) == 4);
    assert!(size_of::<Snapshot>() == 1048 && offset_of!(Snapshot, original_volume) == 524);
    assert!(size_of::<Writer>() == 548 && offset_of!(Writer, state) == 16);
    assert!(offset_of!(Writer, failure) == 20 && offset_of!(Writer, name) == 24);
    assert!(size_of::<BitLocker>() == 12 && offset_of!(BitLocker, protection) == 4);
    assert!(offset_of!(BitLocker, conversion) == 8);
};

unsafe extern "C" {
    pub fn skugga_vss_open(context: i32, backup_type: i32, session: *mut *mut Session) -> i32;
    pub fn skugga_vss_kind(
        session: *const Session,
        context: *mut i32,
        backup_type: *mut i32,
    ) -> i32;
    pub fn skugga_vss_gather_metadata(session: *mut Session) -> i32;
    pub fn skugga_vss_start_set(session: *mut Session) -> i32;
    pub fn skugga_vss_add_volume(
        session: *mut Session,
        volume: *const u16,
        length: u32,
        snapshot: *mut Id,
    ) -> i32;
    pub fn skugga_vss_prepare(session: *mut Session) -> i32;
    pub fn skugga_vss_gather_writer_status(session: *mut Session, count: *mut u32) -> i32;
    pub fn skugga_vss_writer(session: *mut Session, index: u32, writer: *mut Writer) -> i32;
    pub fn skugga_vss_create_snapshots(session: *mut Session) -> i32;
    pub fn skugga_vss_snapshot(session: *mut Session, id: *const Id, out: *mut Snapshot) -> i32;
    pub fn skugga_vss_complete(session: *mut Session) -> i32;
    #[allow(dead_code, reason = "releasing a session does it too")]
    pub fn skugga_vss_abort(session: *mut Session) -> i32;
    pub fn skugga_vss_release(session: *mut *mut Session);
    #[allow(dead_code, reason = "nothing asks about BitLocker yet")]
    pub fn skugga_bitlocker_state(volume: *const u16, length: u32, state: *mut BitLocker) -> i32;
}

#[cfg(test)]
mod tests {
    use std::ptr::{null, null_mut};

    use super::*;

    const E_POINTER: i32 = 0x8000_4003_u32.cast_signed();
    const E_INVALIDARG: i32 = 0x8007_0057_u32.cast_signed();

    /// Links the whole shim, but asks Windows for nothing.
    #[test]
    fn missing_session_is_refused() {
        let none = null_mut();
        // SAFETY: the shim checks every pointer for null before it uses any.
        let results = unsafe {
            [
                skugga_vss_open(CONTEXT_BACKUP, BACKUP_TYPE_COPY, null_mut()),
                skugga_vss_kind(none, null_mut(), null_mut()),
                skugga_vss_gather_metadata(none),
                skugga_vss_start_set(none),
                skugga_vss_add_volume(none, null(), 0, null_mut()),
                skugga_vss_prepare(none),
                skugga_vss_gather_writer_status(none, null_mut()),
                skugga_vss_writer(none, 0, null_mut()),
                skugga_vss_create_snapshots(none),
                skugga_vss_snapshot(none, null(), null_mut()),
                skugga_vss_complete(none),
                skugga_vss_abort(none),
                skugga_bitlocker_state(null(), 0, null_mut()),
            ]
        };
        assert_eq!(results, [E_POINTER; 13]);
    }

    #[test]
    fn release_without_a_session_is_harmless() {
        let mut session = null_mut();
        // SAFETY: null stands for a session that was released, and may be passed instead of the
        // address of one.
        unsafe {
            skugga_vss_release(&raw mut session);
            skugga_vss_release(null_mut());
        }
        assert!(session.is_null());
    }

    #[test]
    fn malformed_volume_name_is_refused_with_no_state() {
        let unknown = BitLocker {
            lock: u32::MAX,
            protection: u32::MAX,
            conversion: u32::MAX,
        };
        let too_long = [u16::from(b'x'); TEXT_CAPACITY + 1];
        let with_zero = [u16::from(b'x'), 0, u16::from(b'x')];
        for name in [&too_long[..], &with_zero, &[]] {
            let mut state = BitLocker {
                lock: 0,
                protection: 0,
                conversion: 0,
            };
            let length = u32::try_from(name.len()).unwrap();
            // SAFETY: `name` is readable for `length` units, and `state` is writable.
            let result = unsafe { skugga_bitlocker_state(name.as_ptr(), length, &raw mut state) };
            assert_eq!((result, state), (E_INVALIDARG, unknown), "{length}");
        }
    }
}
