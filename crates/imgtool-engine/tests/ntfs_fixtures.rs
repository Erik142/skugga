//! The NTFS volumes under `tests/data/ntfs` are usable as a reference (disk-layout NFR-04).
//! `tools/make-ntfs-fixtures.sh` made them with ntfs-3g; no code of this project was involved.

use std::fs;
use std::path::Path;

const FIXTURES: [&str; 6] = [
    "f1-clusters-512",
    "f2-clusters-4k",
    "f3-clusters-64k",
    "f4-fragmented",
    "f5-full",
    "f6-compressed",
];

fn read(file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/ntfs")
        .join(file);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The value after `key=` in the record that the ntfs tools left for `name`.
fn recorded(name: &str, key: &str) -> String {
    let record = String::from_utf8(read(&format!("{name}.txt"))).unwrap();
    record
        .lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("{name}: no {key}"))
        .to_owned()
}

#[test]
fn fixtures_are_complete() {
    for name in FIXTURES {
        let image = zstd::decode_all(&read(&format!("{name}.img.zst"))[..])
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(&image[3..11], b"NTFS    ", "{name}");
        assert_eq!(image[510..512], [0x55, 0xAA], "{name}");

        let cluster_size: usize = recorded(name, "cluster_size").parse().unwrap();
        let clusters: usize = recorded(name, "cluster_count").parse().unwrap();
        // The backup boot sector follows the last cluster, so less than one cluster is left over.
        let left_over = image.len() - clusters * cluster_size;
        assert!((512..=cluster_size).contains(&left_over), "{name}");
        assert_eq!(recorded(name, "serial_number").len(), 16, "{name}");

        // The size of `$Bitmap` is a multiple of 8 bytes.
        let bitmap = read(&format!("{name}.bitmap"));
        assert_eq!(bitmap.len(), clusters.div_ceil(64) * 8, "{name}");
    }
}
