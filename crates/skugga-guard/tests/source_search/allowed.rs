//! The files that may name what BR-07 looks for, each with its one purpose.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The only code that decides whether a disk may be written, and opens it. At most one file.
    Guard,
    /// Asks Windows, or handles the text of device paths. Requests no write access.
    Read,
    /// Changes the disks of the tests, under BR-06.
    Harness,
    /// Shows that something is refused. Requests no write access.
    RefusalTest,
}

/// Paths are relative to the root of the repository, with `/`.
pub const ALLOWED: &[(&str, Purpose)] = &[
    // Refuses the device paths that a user types.
    ("crates/skugga-engine/src/paths.rs", Purpose::Read),
    (
        "crates/skugga-engine/tests/device_paths.rs",
        Purpose::RefusalTest,
    ),
    (
        "crates/skugga-engine/tests/restore_target.rs",
        Purpose::RefusalTest,
    ),
    // The text of the paths of volumes.
    ("crates/skugga-guard/src/places.rs", Purpose::Read),
    ("crates/skugga-guard/src/places/tests.rs", Purpose::Read),
    ("crates/skugga-guard/src/repository/tests.rs", Purpose::Read),
    // Opens disks and volumes without any access, and for writing only a disk that has passed.
    ("crates/skugga-guard/src/windows.rs", Purpose::Guard),
    // Reads disks, to show what is on them.
    ("crates/skugga-guard/tests/common/disk.rs", Purpose::Read),
    // Queries, and two changes on a handle that the caller opened: the sparse flag of a file, and
    // taking a disk offline.
    ("crates/skugga-os/src/windows.rs", Purpose::Read),
    ("crates/skugga-os/src/windows/disk.rs", Purpose::Read),
    ("crates/skugga-os/src/windows/volume.rs", Purpose::Read),
    (
        "crates/skugga-repo/tests/common/programs.rs",
        Purpose::Harness,
    ),
    // Opens disks and volumes without any access.
    (
        "crates/skugga-repo/tests/common/windows_disks.rs",
        Purpose::Read,
    ),
    // The names of the volumes of a fake computer.
    ("crates/skugga-repo/tests/harness_changes.rs", Purpose::Read),
    (
        "crates/skugga-repo/tests/harness_changes/fake.rs",
        Purpose::Read,
    ),
];
