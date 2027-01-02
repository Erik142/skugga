//! What the answers of Windows mean for a backup. Kept apart from the questions, so that the rules
//! are tested on every system.

use std::io;

use skugga_engine::Error;
use skugga_engine::disk::{BitLocker, HResult, SnapshotStage, Volume};
use skugga_os::VolumeExtent;

/// Of the texts in a [`DiskDescription`](skugga_engine::disk::DiskDescription), in bytes.
const MAX_TEXT_LEN: usize = 1024;

/// Why a disk could not be opened. Only administrators may read one.
pub(crate) fn open_failed(error: io::Error) -> Error {
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_ACCESS_DENIED: i32 = 5;
    match error.raw_os_error() {
        Some(ERROR_ACCESS_DENIED) => Error::Snapshot {
            stage: SnapshotStage::Privileges,
            code: hresult(&error),
        },
        Some(ERROR_FILE_NOT_FOUND) => Error::InvalidArgument {
            detail: "there is no disk with this number".into(),
        },
        _ => Error::Source {
            offset: 0,
            source: error,
        },
    }
}

/// As `HRESULT_FROM_WIN32` does it: what is an `HRESULT` already stays as it is.
pub(crate) fn hresult(error: &io::Error) -> HResult {
    const FACILITY_WIN32: u32 = 0x8007_0000;
    const E_UNEXPECTED: u32 = 0x8000_FFFF;
    HResult(match error.raw_os_error() {
        Some(code @ 1..=0xFFFF) => FACILITY_WIN32 | code.cast_unsigned(),
        Some(code) if code < 0 => code.cast_unsigned(),
        _ => E_UNEXPECTED,
    })
}

/// The state of a volume whose boot sector says BitLocker, from its `LockStatus` and
/// `ConversionStatus`. What is not known counts as locked.
pub(crate) fn bitlocker(lock: u32, conversion: u32) -> BitLocker {
    match (lock, conversion) {
        // Encrypted. The protection can still be suspended.
        (0, 1) => BitLocker::Unlocked,
        // Partly encrypted. Without any encryption, the boot sector is about to change.
        (0, 0 | 2..=5) => BitLocker::Converting,
        _ => BitLocker::Locked,
    }
}

/// `state` is a `VSS_WRITER_STATE`. A writer is well from "stable" to "waiting for the end of the
/// backup". All later ones are failures, and 0 is an error of the writer:
/// <https://learn.microsoft.com/windows/win32/api/vss/ne-vss-vss_writer_state>
pub(crate) fn is_writer_well(state: i32, has_failure: bool) -> bool {
    !has_failure && (1..=5).contains(&state)
}

/// Without the spaces that disks fill their names with.
pub(crate) fn short_text(text: &str) -> String {
    let text = text.trim();
    text[..text.floor_char_boundary(MAX_TEXT_LEN)].to_owned()
}

/// `volumes` are on the disk with the number `disk`. `repository` has the parts of all disks that
/// hold it.
pub(crate) fn expect_outside(
    disk: u32,
    volumes: &[Volume],
    repository: &[VolumeExtent],
) -> Result<(), Error> {
    let overlaps = |volume: &Volume, extent: &VolumeExtent| {
        extent.disk == disk
            && extent.offset < volume.offset.saturating_add(volume.len)
            && volume.offset < extent.offset.saturating_add(extent.len)
    };
    let holds = |volume: &Volume| repository.iter().any(|extent| overlaps(volume, extent));
    if volumes.iter().any(holds) {
        return Err(Error::InvalidArgument {
            detail: "the repository is on a volume that is to be stored".into(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denied_access_is_a_lack_of_privileges() {
        let error = open_failed(io::Error::from_raw_os_error(5));
        assert!(
            matches!(
                error,
                Error::Snapshot {
                    stage: SnapshotStage::Privileges,
                    code: HResult(0x8007_0005)
                }
            ),
            "{error:?}"
        );
        assert!(error.to_string().contains("administrator"), "{error}");
    }

    #[test]
    fn missing_disk_is_an_invalid_argument_and_all_else_an_error_of_the_source() {
        let error = open_failed(io::Error::from_raw_os_error(2));
        assert!(matches!(error, Error::InvalidArgument { .. }), "{error:?}");
        // `ERROR_NOT_READY`.
        let error = open_failed(io::Error::from_raw_os_error(21));
        assert!(
            matches!(&error, Error::Source { offset: 0, source }
                if source.raw_os_error() == Some(21)),
            "{error:?}"
        );
    }

    #[test]
    fn code_of_windows_becomes_an_hresult() {
        for (code, expected) in [
            (1, 0x8007_0001),
            (0xFFFF, 0x8007_FFFF),
            // `FVE_E_LOCKED_VOLUME`, which Windows also returns as the last error.
            (0x8031_0000_u32.cast_signed(), 0x8031_0000),
            (0x1_0000, 0x8000_FFFF),
            (0, 0x8000_FFFF),
        ] {
            let error = io::Error::from_raw_os_error(code);
            assert_eq!(hresult(&error), HResult(expected), "{code:#x}");
        }
        let error = io::ErrorKind::InvalidData.into();
        assert_eq!(hresult(&error), HResult(0x8000_FFFF));
    }

    #[test]
    fn only_an_encrypted_volume_that_is_known_to_be_open_is_unlocked() {
        const UNKNOWN: u32 = u32::MAX;
        for (lock, conversion, expected) in [
            (0, 1, BitLocker::Unlocked),
            (0, 0, BitLocker::Converting),
            (0, 2, BitLocker::Converting),
            (0, 5, BitLocker::Converting),
            (0, 6, BitLocker::Locked),
            (0, UNKNOWN, BitLocker::Locked),
            (1, 1, BitLocker::Locked),
            (1, UNKNOWN, BitLocker::Locked),
            (2, 1, BitLocker::Locked),
            (UNKNOWN, UNKNOWN, BitLocker::Locked),
        ] {
            assert_eq!(bitlocker(lock, conversion), expected, "{lock} {conversion}");
        }
    }

    #[test]
    fn writer_is_well_only_without_a_failure_and_in_a_known_state() {
        let well: Vec<_> = (-1..=17).filter(|it| is_writer_well(*it, false)).collect();
        assert_eq!(well, [1, 2, 3, 4, 5]);
        assert!(!(-1..=17).any(|state| is_writer_well(state, true)));
    }

    #[test]
    fn text_is_trimmed_and_cut_between_two_characters() {
        assert_eq!(short_text("  Virtual Disk    "), "Virtual Disk");
        assert_eq!(short_text("   "), "");
        // The last character would end in byte 1025.
        let long = format!("{}\u{e5}", "x".repeat(1023));
        assert_eq!(short_text(&long), "x".repeat(1023));
        assert_eq!(short_text(&long[1..]), long[1..]);
    }

    #[test]
    fn repository_on_a_stored_volume_is_refused() {
        let volume = |offset, len| Volume {
            name: String::new(),
            offset,
            len,
            is_ntfs: true,
            bitlocker: BitLocker::Off,
        };
        // Of disk 2. What lies between them is excluded.
        let volumes = [volume(10, 10), volume(30, 10)];
        let on = |disk, offset, len| VolumeExtent { disk, offset, len };
        for (repository, is_accepted) in [
            // On another computer.
            (vec![], true),
            (vec![on(1, 10, 10)], true),
            (vec![on(2, 20, 10)], true),
            (vec![on(2, 0, 10), on(2, 40, u64::MAX)], true),
            (vec![on(2, 10, 10)], false),
            (vec![on(2, 30, 10)], false),
            // In a virtual disk, whose file is there.
            (vec![on(5, 0, 50), on(2, 30, 10)], false),
            // The answers of Windows do not agree about the volume.
            (vec![on(2, 19, 1)], false),
            (vec![on(2, 0, 11)], false),
            (vec![on(2, 0, u64::MAX)], false),
        ] {
            let result = expect_outside(2, &volumes, &repository);
            let is_refused = matches!(result, Err(Error::InvalidArgument { .. }));
            assert_eq!(is_refused, !is_accepted, "{repository:?}: {result:?}");
        }
    }
}
