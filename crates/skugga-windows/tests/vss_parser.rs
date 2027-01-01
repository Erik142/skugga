//! The parser of NTFS, which reads an image without Windows, against what Windows says about the
//! same volume. The disks are images of the harness, which refuses every computer other than a
//! hosted runner.
#![cfg(windows)]

#[allow(dead_code, reason = "shared with other tests")]
mod common;

use std::io;
use std::path::Path;

use common::device::Device;
use common::fixtures::{Fixture, V1, V2, V3};
use common::reference::{RawVolume, Shape, is_set};
use common::vhdx::Harness;
use common::vhdx::disks::{Disk, Kind};
use skugga_engine::Error;
use skugga_engine::layout::DiskLayout;
use skugga_engine::probe::Allocation;
use skugga_engine::source::{BlockSource, Provenance};

/// How many differing clusters a failed test names.
const NAMED: usize = 20;

/// The bytes of a disk, which the parser takes for an image.
struct RawDisk(Device);

impl BlockSource for RawDisk {
    fn size(&self) -> u64 {
        self.0.size()
    }

    /// A disk reads only whole sectors.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        const SECTOR: u64 = 512;
        let start = offset / SECTOR * SECTOR;
        let end = (offset + buf.len() as u64).next_multiple_of(SECTOR);
        let sectors = self.0.read(start, usize::try_from(end - start).unwrap());
        let skipped = usize::try_from(offset - start).unwrap();
        buf.copy_from_slice(&sectors[skipped..][..buf.len()]);
        Ok(())
    }

    fn check_unchanged(&self) -> io::Result<()> {
        Ok(())
    }

    fn provenance(&self) -> Provenance {
        Provenance::IMAGE_FILE
    }

    fn expect_outside(&self, _: &Path) -> Result<(), Error> {
        Ok(())
    }
}

/// What Windows says about the volume. It mounts the volume if it is dismounted.
fn ask_windows(root: &Path) -> (Shape, Vec<u8>) {
    let volume = Device::volume(root.to_str().unwrap());
    (volume.shape(), volume.bitmap())
}

/// The used clusters, or `None` if the parser does not trust the volume. That lies in the only
/// partition of the same length.
fn parse(disk: u32, shape: Shape) -> Option<Vec<u8>> {
    let source = RawDisk(Device::disk(disk));
    let gpt = DiskLayout::read(&source, None).unwrap().gpt;
    let partitions = gpt.partitions.iter();
    let found: Vec<_> = partitions.filter(|it| it.len == shape.len).collect();
    let [partition] = found[..] else {
        panic!("{:?}", gpt.partitions);
    };
    let start = partition.first_lba * u64::from(gpt.sector_size.bytes());
    let range = start..start + partition.len;
    match Allocation::read(&source, range, gpt.sector_size).unwrap() {
        Allocation::Used(used) => Some(used.within(&source, 0..shape.len).unwrap()),
        Allocation::AllUsed { reason } => {
            println!("everything counts as used: {reason}");
            None
        }
    }
}

/// Makes the volume, and returns whether the parser trusts it. If Windows itself changes the volume
/// meanwhile, neither of its two answers is about what the parser has read.
fn check_volume(harness: &Harness, fixture: Fixture) -> bool {
    const ATTEMPTS: usize = 5;
    let gib = fixture.mib.unwrap() / 1024 + 1;
    let vhdx = harness.create_sized("parser", gib, 512).unwrap();
    vhdx.attach().unwrap();
    let disk = Disk::of(&vhdx).unwrap();
    fixture.make(&disk);
    let (root, number) = (disk.root().unwrap(), vhdx.disk_number().unwrap());
    for _ in 0..ATTEMPTS {
        let windows = ask_windows(&root);
        disk.change(Kind::Dismount).unwrap();
        let parsed = parse(number, windows.0);
        if ask_windows(&root) == windows {
            let is_trusted = parsed.is_some();
            parsed
                .iter()
                .for_each(|parsed| expect_same(parsed, &windows));
            return is_trusted;
        }
        println!("Windows changed the volume");
    }
    panic!("Windows changed the volume {ATTEMPTS} times");
}

fn expect_same(parsed: &[u8], (shape, bitmap): &(Shape, Vec<u8>)) {
    // What follows the last whole cluster counts as used.
    let is_used = |unit| unit >= shape.clusters || is_set(bitmap, unit);
    let units = shape.len.div_ceil(shape.cluster_size);
    assert_eq!(parsed.len() as u64, units.div_ceil(8));
    let differing = (0..units).filter(|&unit| is_set(parsed, unit) != is_used(unit));
    let differing: Vec<_> = differing.collect();
    let named: Vec<_> = differing.iter().take(NAMED).collect();
    assert!(differing.is_empty(), "{} units: {named:?}", differing.len());
    println!("{shape:?}: the parser agrees with Windows");
}

/// AC-05. Each volume is on a disk of its own, because the harness dismounts only the first volume
/// of a disk.
#[test]
fn portable_parser_agrees_with_windows() {
    let harness = Harness::start().unwrap();
    let trusted = [V1, V2, V3].map(|fixture| check_volume(&harness, fixture));
    println!("trusted: {trusted:?}");
    assert!(trusted.contains(&true));
}
