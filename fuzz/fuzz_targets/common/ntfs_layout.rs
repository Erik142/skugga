//! The input of `fuzz_ntfs_bitmap` after its mode byte, which the seeds follow too. It holds the
//! parts of a volume with clusters of 4096 bytes and records of 1024 bytes, one after another.

pub const CLUSTER: u64 = 4096;
pub const RECORD: usize = 1024;

/// The place of a part in the volume and its length in the input.
pub const PARTS: [(u64, usize); 4] = [
    // The boot sector.
    (0, 512),
    // `$MFT` up to the record of `$Bitmap`.
    (4 * CLUSTER, 7 * RECORD),
    // The restart pages of `$LogFile`.
    (10 * CLUSTER, 2 * 4096),
    // `$Bitmap`.
    (7 * CLUSTER, 512),
];
/// The clusters of `$LogFile`. What no part holds of them is 0xFF, as in an empty log.
pub const LOG_RUNS: [(u64, u64); 2] = [(10, 30), (60, 20)];
