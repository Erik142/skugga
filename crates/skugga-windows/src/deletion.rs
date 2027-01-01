//! Deletes one snapshot, for the tests alone. The rest of the crate only releases its own.

use crate::vss::{HResult, Id, check};

unsafe extern "C" {
    /// See `shim/delete.cpp`.
    fn skugga_vss_delete_snapshot(id: *const Id) -> i32;
}

/// Deletes the snapshot with this id, whoever created it. Only the harness of the tests may call
/// this, because it checks first whose snapshot it is.
pub fn vss_delete_snapshot(id: Id) -> Result<(), HResult> {
    // SAFETY: `id` is readable.
    check(unsafe { skugga_vss_delete_snapshot(&raw const id) })
}

#[cfg(test)]
mod tests {
    use std::ptr::null;

    use super::*;

    /// Links the function, but asks Windows for nothing.
    #[test]
    fn missing_id_is_refused() {
        const E_POINTER: i32 = 0x8000_4003_u32.cast_signed();
        // SAFETY: the shim checks the pointer for null before it uses it.
        let result = unsafe { skugga_vss_delete_snapshot(null()) };
        assert_eq!(result, E_POINTER);
    }
}
