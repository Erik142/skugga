//! Asks Windows about BitLocker.

use skugga_engine::disk::BitLocker;

use crate::{answers, ffi};

/// The state of a volume whose boot sector says BitLocker. `volume` is its GUID path, with a
/// backslash at the end. If Windows does not answer, the volume counts as locked.
///
/// The calling thread must not be in a single-threaded apartment of COM.
pub(crate) fn state(volume: &str) -> BitLocker {
    let volume: Vec<_> = volume.encode_utf16().collect();
    // A name of this length is refused before it is read.
    let length = u32::try_from(volume.len()).unwrap_or(u32::MAX);
    let mut state = ffi::BitLocker {
        lock: u32::MAX,
        protection: u32::MAX,
        conversion: u32::MAX,
    };
    // SAFETY: `volume` is readable for `length` units, and `state` is writable.
    let result = unsafe { ffi::skugga_bitlocker_state(volume.as_ptr(), length, &raw mut state) };
    if result < 0 {
        return BitLocker::Locked;
    }
    answers::bitlocker(state.lock, state.conversion)
}
