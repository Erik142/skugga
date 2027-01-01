//! Images that hold the disk of another file.

use std::rc::Rc;
use std::{fs, mem};

use super::vhdx::fixed::footer;
use super::{Disks, harness, is_listed, ledger};

const MIB: usize = 1 << 20;

#[test]
fn copy_has_the_disk_and_a_footer_and_is_removed() {
    let directory = tempfile::tempdir().unwrap();
    let raw = directory.path().join("raw");
    // Longer than a piece, which is 1 MiB. The second one is zero.
    let mut disk = vec![0; 2 * MIB + 1024];
    disk[1] = 1;
    disk[2 * MIB + 1023] = 2;
    fs::write(&raw, &disk).unwrap();
    let images = directory.path().join("images");
    let disks = Rc::default();
    let killed = harness(&images, &disks).unwrap();
    let copy = killed.create_copy("copy", &raw).unwrap();
    let path = copy.path().to_owned();
    let content = fs::read(&path).unwrap();
    assert!(content[..disk.len()] == disk);
    assert_eq!(content.len(), disk.len() + 512);
    assert!(is_listed(&path));
    copy.attach().unwrap();
    drop(copy);
    assert!(!path.exists());

    let left = killed.create_copy("left", &raw).unwrap();
    left.attach().unwrap();
    let path = left.path().to_owned();
    mem::forget(left);
    drop(killed);
    drop(harness(&images, &disks).unwrap());
    let disks: &Disks = &disks.borrow();
    assert_eq!(disks.detached.last(), Some(&path));
    assert!(disks.attached.is_empty() && !path.exists());
    assert_eq!(ledger::read(&images).unwrap(), []);
}

/// The fields by their places in the specification. The last disk is larger than its geometry can
/// say.
#[test]
fn footer_describes_a_disk_of_fixed_size() {
    for (len, geometry) in [
        (64_u64 << 20, [0x03, 0xC3, 8, 17]),
        (1 << 30, [0x08, 0x20, 16, 63]),
        (1 << 40, [0xFF, 0xFF, 16, 255]),
    ] {
        let footer = footer(len, 7);
        assert_eq!(&footer[..8], b"conectix");
        assert_eq!(footer[8..16], [0, 0, 0, 2, 0, 1, 0, 0]);
        assert_eq!(footer[16..24], [0xFF; 8]);
        assert_eq!(footer[40..48], len.to_be_bytes());
        assert_eq!(footer[48..56], len.to_be_bytes());
        assert_eq!(footer[56..60], geometry, "{len} bytes");
        assert_eq!(footer[60..64], [0, 0, 0, 2]);
        assert_eq!(footer[68..84], 7_u128.to_be_bytes());
        // Of all bytes but the sum itself.
        let sum = |bytes: &[u8]| bytes.iter().map(|&byte| u32::from(byte)).sum::<u32>();
        let expected = !(sum(&footer[..64]) + sum(&footer[68..]));
        assert_eq!(footer[64..68], expected.to_be_bytes());
    }
}
