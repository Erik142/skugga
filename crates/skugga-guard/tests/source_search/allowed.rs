//! The files that may name what BR-07 looks for, each with its one purpose.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The only code that decides whether a disk may be written, and opens it. At most one file.
    Guard,
    /// Asks Windows, or handles the text of device paths. Requests no write access.
    Read,
    /// Takes a disk offline, brings it online, or makes Windows read its partition table again, on
    /// a handle that only the guard can open for writing. Changes nothing else, and asks for no
    /// write access.
    Offline,
    /// Changes the disks of the tests, under BR-06.
    Harness,
    /// Has the text of the scripts and queries of the harness, or a test of them. Starts no
    /// program, and requests no write access.
    Script,
    /// Names a program where it does nothing to a disk, but never in a command. All else is
    /// reported as in a file that is not listed.
    Mention,
    /// Deletes one snapshot for a test, or makes that possible. All else is reported as in a file
    /// that is not listed.
    Deletion,
    /// Shows that something is refused. Requests no write access.
    RefusalTest,
}

/// Paths are relative to the root of the repository, with `/`.
pub const ALLOWED: &[(&str, Purpose)] = &[
    // The shell of a step that sets two variables.
    (".github/workflows/ci.yml", Purpose::Mention),
    // Messages about a volume that a program has left unfinished, and the names of test cases.
    ("crates/skugga-engine/src/ntfs/volume.rs", Purpose::Mention),
    ("crates/skugga-engine/tests/ntfs_clean.rs", Purpose::Mention),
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
    (
        "crates/skugga-guard/src/repository/tests/volumes.rs",
        Purpose::Read,
    ),
    // Opens disks and volumes without any access, and for writing only a disk that has passed.
    ("crates/skugga-guard/src/windows.rs", Purpose::Guard),
    // Reads disks, to show what is on them.
    ("crates/skugga-guard/tests/common/disk.rs", Purpose::Read),
    // The text of the names of disks.
    ("crates/skugga-os/src/answer.rs", Purpose::Read),
    // Queries, and one change on a handle that the caller opened: the sparse flag of a file.
    ("crates/skugga-os/src/windows.rs", Purpose::Read),
    // Sends the control codes that the other files of its folder name.
    ("crates/skugga-os/src/windows/control.rs", Purpose::Read),
    // Makes the file of a virtual disk for the harness. Attaches none.
    (
        "crates/skugga-os/src/windows/create_image.rs",
        Purpose::Harness,
    ),
    ("crates/skugga-os/src/windows/disk.rs", Purpose::Read),
    ("crates/skugga-os/src/windows/offline.rs", Purpose::Offline),
    ("crates/skugga-os/src/windows/volume.rs", Purpose::Read),
    // The scripts for one image, which the next file starts.
    ("crates/skugga-repo/tests/common/image.rs", Purpose::Script),
    (
        "crates/skugga-repo/tests/common/programs.rs",
        Purpose::Harness,
    ),
    // The text of the names of volumes.
    ("crates/skugga-repo/tests/common/names.rs", Purpose::Read),
    // Fixed queries that change nothing.
    (
        "crates/skugga-repo/tests/common/queries.rs",
        Purpose::Script,
    ),
    // Opens disks and volumes without any access.
    (
        "crates/skugga-repo/tests/common/windows_disks.rs",
        Purpose::Read,
    ),
    // What the harness would start, compared or run on a fake computer.
    (
        "crates/skugga-repo/tests/harness_changes.rs",
        Purpose::Script,
    ),
    (
        "crates/skugga-repo/tests/harness_changes/fake.rs",
        Purpose::Script,
    ),
    (
        "crates/skugga-repo/tests/harness_changes/restoring.rs",
        Purpose::Script,
    ),
    (
        "crates/skugga-repo/tests/harness_changes/snapshots.rs",
        Purpose::Script,
    ),
    (
        "crates/skugga-repo/tests/vhdx_harness/images.rs",
        Purpose::Script,
    ),
    // The function that deletes a snapshot for the harness, and its feature, which only the tests
    // of the crate enable.
    ("crates/skugga-windows/Cargo.toml", Purpose::Deletion),
    ("crates/skugga-windows/shim/delete.cpp", Purpose::Deletion),
    ("crates/skugga-windows/src/deletion.rs", Purpose::Deletion),
    ("crates/skugga-windows/src/lib.rs", Purpose::Deletion),
    (
        "crates/skugga-windows/tests/common/deletion.rs",
        Purpose::Deletion,
    ),
    // Opens disks and snapshots for reading, and volumes without any access.
    ("crates/skugga-windows/src/device.rs", Purpose::Read),
    // Reads disks, volumes and snapshots, and asks about them. One change on a handle that the
    // caller opened: a new file gets compressed.
    (
        "crates/skugga-windows/tests/common/device.rs",
        Purpose::Read,
    ),
    // Reads a disk.
    ("crates/skugga-windows/tests/vss_device.rs", Purpose::Read),
    // Reads volumes and snapshots, and asks for their length.
    (
        "crates/skugga-windows/tests/vss_lifecycle.rs",
        Purpose::Read,
    ),
];
