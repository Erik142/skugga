//! Reads arbitrary bytes as a disk image with a GPT.
//!
//! The first byte is the mode: bit 0 corrects the checksums of the tables, and bits 1 and 2 give
//! the sector size: 0 detects it, 1 is 512, anything else is 4096. The rest is the image.
#![no_main]

mod common;
#[path = "common/gpt.rs"]
mod gpt;

use imgtool_engine::layout::DiskLayout;
use imgtool_engine::source::MemorySource;
use imgtool_format::gpt::{DiskSize, Gpt};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let Some((&mode, bytes)) = input.split_first() else {
        return;
    };
    let hint = match (mode >> 1) & 3 {
        0 => None,
        1 => Some(512),
        _ => Some(4096),
    };
    let mut image = bytes.to_vec();
    if common::fixes_checksum(mode) {
        let detected = if image.get(512..520) == Some(b"EFI PART") {
            512
        } else {
            4096
        };
        gpt::fix_checksums(&mut image, 0, hint.unwrap_or(detected) as usize);
    }
    let source = MemorySource::new(image.clone());
    let Ok(layout) = DiskLayout::read(&source, hint) else {
        return;
    };
    common::accepted(mode);
    for extent in &layout.raw_extents {
        let start = extent.offset as usize;
        assert_eq!(extent.bytes, image[start..start + extent.bytes.len()]);
    }
    let disk = DiskSize {
        sector_size: layout.gpt.sector_size,
        len: image.len() as u64,
    };
    let [primary, backup] = &layout.raw_extents;
    assert_eq!(Gpt::parse(disk, primary, backup), Ok(layout.gpt));
});
