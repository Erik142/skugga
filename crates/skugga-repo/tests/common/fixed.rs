//! A disk in a file as it is, which Windows attaches as a virtual disk of fixed size (VHD). That is
//! the content of the disk and a footer after it, as the "Virtual Hard Disk Image Format
//! Specification" of Microsoft describes it.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const FOOTER_LEN: usize = 512;
/// How much is copied at once.
const PIECE_LEN: usize = 1 << 20;

/// Makes a new file with the disk in `raw`, whose length is a multiple of 512. What is zero takes
/// space too, because Windows attaches no file with holes.
pub fn write(path: &Path, raw: &Path) -> io::Result<()> {
    let mut raw = File::open(raw)?;
    let len = raw.metadata()?.len();
    let mut image = File::create_new(path)?;
    image.set_len(len)?;
    let mut piece = vec![0; PIECE_LEN];
    for start in (0..len).step_by(PIECE_LEN) {
        // At most `PIECE_LEN`.
        let piece = &mut piece[..(len - start).min(PIECE_LEN as u64) as usize];
        raw.read_exact(piece)?;
        // The new file is zero already.
        if piece.iter().any(|&byte| byte != 0) {
            image.seek(SeekFrom::Start(start))?;
            image.write_all(piece)?;
        }
    }
    let age = SystemTime::now().duration_since(UNIX_EPOCH);
    let id = age.map_err(io::Error::other)?.as_nanos();
    image.seek(SeekFrom::Start(len))?;
    image.write_all(&footer(len, id))?;
    image.sync_all()
}

/// `len` is that of the disk. No other disk on the computer has the same `id`.
pub fn footer(len: u64, id: u128) -> [u8; FOOTER_LEN] {
    const FIXED: u32 = 2;
    let (cylinders, heads, sectors) = geometry(len / 512);
    let mut footer = [0; FOOTER_LEN];
    let mut put = |at: usize, bytes: &[u8]| footer[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"conectix");
    // A bit that is always set, and the version of the format.
    put(8, &2_u32.to_be_bytes());
    put(12, &0x0001_0000_u32.to_be_bytes());
    // No other header follows.
    put(16, &u64::MAX.to_be_bytes());
    put(28, b"skug");
    put(36, b"Wi2k");
    // At first and now.
    put(40, &len.to_be_bytes());
    put(48, &len.to_be_bytes());
    put(56, &cylinders.to_be_bytes());
    put(58, &[heads, sectors]);
    put(60, &FIXED.to_be_bytes());
    put(68, &id.to_be_bytes());
    let sum: u32 = footer.iter().map(|&byte| u32::from(byte)).sum();
    footer[64..68].copy_from_slice(&(!sum).to_be_bytes());
    footer
}

/// Cylinders, heads and sectors per track, by the rule in the specification. Windows takes the size
/// from the other fields.
fn geometry(sectors: u64) -> (u16, u8, u8) {
    const MAX_CYLINDERS: u64 = 65535;
    let sectors = sectors.min(MAX_CYLINDERS * 16 * 255);
    let (heads, per_track) = if sectors >= MAX_CYLINDERS * 16 * 63 {
        (16, 255)
    } else {
        let heads = (sectors / 17).div_ceil(1024).max(4);
        match sectors / 17 < heads * 1024 && heads <= 16 {
            true => (heads, 17),
            false if sectors / 31 < 16 * 1024 => (16, 31),
            false => (16, 63),
        }
    };
    // Each fits, because of the limits above.
    let cylinders = sectors / per_track / heads;
    (cylinders as u16, heads as u8, per_track as u8)
}
