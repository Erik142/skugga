//! Reads the allocation of an NTFS volume: the file records of `$MFT`, `$LogFile`, `$Volume` and
//! `$Bitmap`, the restart pages of the log, the run lists and the bitmap.
//!
//! The first byte is the mode: bit 0 writes the check value of each record and restart page to
//! the ends of its 512-byte units, so that the fuzzer gets past the fixups. The layout of the
//! rest is in `common/ntfs_layout.rs`.
#![no_main]

mod common;
#[path = "common/ntfs.rs"]
mod ntfs;
#[path = "common/ntfs_layout.rs"]
mod ntfs_layout;

use imgtool_engine::probe::{Allocation, UsedClusters};
use imgtool_format::gpt::SectorSize;
use libfuzzer_sys::fuzz_target;
use ntfs::{Piece, Sparse};
use ntfs_layout::{CLUSTER, LOG_RUNS, PARTS, RECORD};

const PARTITION_LEN: u64 = 1 << 40;
/// How much of the bitmap is asked for at once.
const WINDOW: u64 = 4096 * CLUSTER;
/// The records that are parsed: `$MFT`, `$LogFile`, `$Volume` and `$Bitmap`.
const PARSED_RECORDS: [usize; 4] = [0, 2, 3, 6];

/// The fixup table says where the check value is.
fn fix(record: &mut [u8]) {
    let table = usize::from(u16::from_le_bytes([record[4], record[5]]));
    let Some(&[low, high]) = record.get(table..).and_then(<[u8]>::first_chunk) else {
        return;
    };
    for unit in record.chunks_exact_mut(512) {
        unit[510..].copy_from_slice(&[low, high]);
    }
}

fn check_window(used: &UsedClusters, source: &Sparse<'_>, start: u64) {
    let end = PARTITION_LEN.min(start + WINDOW);
    let bits = used
        .within(source, start..end)
        .expect("the source has no errors");
    assert_eq!(
        bits.len() as u64,
        (end - start).div_ceil(CLUSTER).div_ceil(8)
    );
}

fuzz_target!(|input: &[u8]| {
    let Some((&mode, bytes)) = input.split_first() else {
        return;
    };
    let mut rest = bytes;
    let mut parts = PARTS.map(|(_, len)| {
        let (taken, left) = rest.split_at(len.min(rest.len()));
        rest = left;
        let mut part = taken.to_vec();
        part.resize(len, 0);
        part
    });
    if common::fixes_checksum(mode) {
        let [_, mft, log, _] = &mut parts;
        for number in PARSED_RECORDS {
            fix(&mut mft[number * RECORD..][..RECORD]);
        }
        log.chunks_exact_mut(4096).for_each(fix);
    }
    let source = Sparse {
        size: PARTITION_LEN,
        pieces: PARTS
            .iter()
            .zip(&parts)
            .map(|(&(at, _), bytes)| Piece { at, bytes })
            .collect(),
        filled: LOG_RUNS
            .map(|(start, len)| start * CLUSTER..(start + len) * CLUSTER)
            .to_vec(),
        fill: 0xFF,
    };
    let allocation = Allocation::read(&source, 0..PARTITION_LEN, SectorSize::B512)
        .expect("the source has no errors");
    let Allocation::Used(used) = allocation else {
        return;
    };
    common::accepted(mode);
    check_window(&used, &source, 0);
    check_window(&used, &source, PARTITION_LEN - WINDOW);
});
