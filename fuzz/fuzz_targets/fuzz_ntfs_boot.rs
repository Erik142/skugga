//! Reads an arbitrary boot sector of a partition.
//!
//! The first byte is the mode: bit 0 adds the NTFS name and the signature, which stand in for a
//! checksum, and bit 1 selects a disk with sectors of 4096 bytes. The rest is the boot sector.
#![no_main]

mod common;
#[path = "common/ntfs.rs"]
mod ntfs;

use imgtool_engine::probe::{Allocation, FileSystem};
use imgtool_format::gpt::SectorSize;
use libfuzzer_sys::fuzz_target;
use ntfs::{Piece, Sparse};

/// Large enough for any size that a volume states in practice.
const PARTITION_LEN: u64 = 1 << 50;

fuzz_target!(|input: &[u8]| {
    let Some((&mode, bytes)) = input.split_first() else {
        return;
    };
    let mut sector = [0; 512];
    let len = bytes.len().min(sector.len());
    sector[..len].copy_from_slice(&bytes[..len]);
    if common::fixes_checksum(mode) {
        sector[3..11].copy_from_slice(b"NTFS    ");
        sector[510..].copy_from_slice(&[0x55, 0xAA]);
    }
    let sector_size = if mode & 2 == 0 {
        SectorSize::B512
    } else {
        SectorSize::B4096
    };
    let source = Sparse {
        size: PARTITION_LEN,
        pieces: vec![Piece {
            at: 0,
            bytes: &sector,
        }],
        filled: vec![],
        fill: 0,
    };
    let probed = FileSystem::probe(&source, 0..PARTITION_LEN).expect("the source has no errors");
    if matches!(probed, FileSystem::Ntfs(_)) {
        common::accepted(mode);
    }
    Allocation::read(&source, 0..PARTITION_LEN, sector_size).expect("the source has no errors");
});
