//! Writes seed inputs for every fuzz target into `fuzz/corpus`, from the golden repository and,
//! for the disk targets, from the test builders. The input layouts are described in the targets.

#[path = "../../crates/skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../crates/skugga-engine/tests/support/ntfs_builder.rs"]
mod ntfs_builder;
#[path = "../fuzz_targets/common/ntfs_layout.rs"]
mod ntfs_layout;
#[allow(dead_code, reason = "shared with the tests")]
#[path = "../../crates/skugga-engine/tests/support/ntfs_log.rs"]
mod ntfs_log;
#[allow(dead_code, reason = "shared with the tests")]
#[path = "../../crates/skugga-engine/tests/support/ntfs_volume.rs"]
mod ntfs_volume;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use skugga_format::blob::{BlobId, BlobRecord, Encoding, RECORD_HEADER_LEN};
use skugga_format::config::ChunkSize;
use skugga_format::header::{ObjectId, TRAILER_LEN};
use skugga_format::manifest::{Manifest, Stream, StreamContent};
use skugga_format::pack::RecordWalk;
use skugga_format::region_map::CHUNKS_PER_REGION;

use gpt_builder::{Entry, GptImage, name as partition_name};
use ntfs_builder::Boot;
use ntfs_layout::{CLUSTER, LOG_RUNS, PARTS, RECORD};
use ntfs_log::RestartPage;
use ntfs_volume::Volume;

const RAW: u8 = 0;
const FIX: u8 = 1;
/// Tells `fuzz_region_map` that the stream holds all sectors.
const ALL_SECTORS: u8 = 0x80;
/// Tells `fuzz_manifest` to correct the partition tables too.
const FIX_TABLES: u8 = 0x80;
/// The chunk size of the golden repository, which the targets select with 0.
const CHUNK_SIZE: u32 = 64 << 10;

fn main() {
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/skugga-repo/tests/data/golden");
    let chunk_size = ChunkSize::new(CHUNK_SIZE).expect("a valid chunk size");

    seed_sealed("config", &[golden.join("repo.cfg")]);
    seed_sealed("index", &files(&golden.join("index")));
    seed_sealed("tombstone", &files(&golden.join("tombstones")));
    let manifests = files(&golden.join("manifests"));
    seed_sealed("manifest", &manifests);
    seed_manifest_tables(&manifests);
    seed_failed_writers(&manifests);
    seed_unreadable_ranges(&manifests);
    seed_gpt();
    seed_ntfs();

    let blobs = seed_packs(&files(&golden.join("packs")), chunk_size);
    seed_region_maps(&manifests, &blobs, chunk_size);
}

/// All files below `dir`.
fn files(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).expect("the golden repository is readable");
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.expect("readable entry").path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

fn write(target: &str, name: &str, mode: u8, parts: &[&[u8]]) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("corpus/fuzz_{target}"));
    fs::create_dir_all(&dir).expect("corpus directory");
    let input = [&[mode][..], &parts.concat()].concat();
    fs::write(dir.join(format!("seed-{name}")), input).expect("seed is written");
}

fn name(path: &Path) -> &str {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .expect("a file name")
}

fn seed_sealed(target: &str, paths: &[PathBuf]) {
    for path in paths {
        let file = fs::read(path).expect("golden file");
        let name = name(path);
        write(target, &format!("{name}-raw"), RAW, &[&file]);
        let content = &file[..file.len() - TRAILER_LEN];
        write(target, &format!("{name}-fix"), FIX, &[content]);
    }
}

fn seed_manifest_tables(paths: &[PathBuf]) {
    for path in paths {
        let file = fs::read(path).expect("golden manifest");
        let content = &file[..file.len() - TRAILER_LEN];
        let name = format!("{}-tables", name(path));
        write("manifest", &name, FIX | FIX_TABLES, &[content]);
    }
}

/// The golden manifests with two failed writers, which none of them has. Only that of the disk may
/// have them.
fn seed_failed_writers(paths: &[PathBuf]) {
    let mut section = Vec::new();
    // Tag 7, not critical, with a body of 64 bytes: entry count, number of failed writers, and
    // twice a class id, a code, the length of the name and the name.
    section.extend_from_slice(&[7, 0, 0, 0, 0, 0, 0, 0]);
    section.extend_from_slice(&64_u64.to_le_bytes());
    section.extend_from_slice(&[2, 0, 0, 0, 2, 0, 0, 0]);
    for name in [b"SqlS", b"WMI "] {
        section.extend_from_slice(&[1; 16]);
        section.extend_from_slice(&0x8004_23F4_u32.to_le_bytes());
        section.extend_from_slice(&[4, 0, 0, 0]);
        section.extend_from_slice(name);
    }
    for path in paths {
        let file = fs::read(path).expect("golden manifest");
        let content = &file[..file.len() - TRAILER_LEN];
        let name = format!("{}-writers", name(path));
        write("manifest", &name, FIX, &[content, &section]);
    }
}

/// The golden manifests with the first 4 KiB of stream 0 as unreadable, which none of them has.
fn seed_unreadable_ranges(paths: &[PathBuf]) {
    let mut section = Vec::new();
    // Tag 8, critical, with a body of 24 bytes: stream index, count, offset and length.
    section.extend_from_slice(&[8, 0, 1, 0, 0, 0, 0, 0]);
    section.extend_from_slice(&24_u64.to_le_bytes());
    section.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0]);
    section.extend_from_slice(&0_u64.to_le_bytes());
    section.extend_from_slice(&4096_u64.to_le_bytes());
    for path in paths {
        let file = fs::read(path).expect("golden manifest");
        let content = &file[..file.len() - TRAILER_LEN];
        let name = format!("{}-unreadable", name(path));
        write("manifest", &name, FIX, &[content, &section]);
    }
}

/// Small disks with both sector sizes, in both modes.
fn seed_gpt() {
    for (sector_size, sectors, selector) in [(512, 64, 1), (4096, 10, 2)] {
        let entry = Entry {
            type_guid: [1; 16],
            guid: [2; 16],
            first_lba: 3,
            last_lba: 4,
            attributes: 1,
            name: partition_name("seed"),
        };
        let mut disk = GptImage::new(sector_size, sectors, vec![Some(entry)]);
        disk.entry_count = 4;
        let image = disk.build();
        for (mode, suffix) in [(RAW, "raw"), (FIX | selector << 1, "fix")] {
            write("gpt", &format!("{sector_size}-{suffix}"), mode, &[&image]);
        }
    }
}

/// A clean volume with an empty log and one with restart pages.
fn seed_ntfs() {
    let boot = Boot {
        total_sectors: 100 * CLUSTER / 512,
        ..Boot::DEFAULT
    };
    for (mode, suffix) in [(RAW, "raw"), (FIX, "fix")] {
        write("ntfs_boot", suffix, mode, &[&boot.build()]);
    }
    let volume = Volume {
        boot,
        cluster_size: CLUSTER as usize,
        record_size: RECORD,
        mft: vec![(4, 2)],
        bitmap: vec![(7, 1)],
        log: LOG_RUNS.to_vec(),
        flags: 0,
    };
    let restart = RestartPage::CLEAN.build().repeat(2);
    for (log, pages) in [("empty", vec![0xFF; restart.len()]), ("restart", restart)] {
        let mut bitmap = vec![0; 512];
        for cluster in volume.system_clusters() {
            bitmap[cluster as usize / 8] |= 1 << (cluster % 8);
        }
        let mut pieces = volume.metadata();
        pieces.extend(volume.place(&volume.log, &pages));
        pieces.extend(volume.place(&volume.bitmap, &bitmap));
        let input = volume_input(&pieces);
        for (mode, suffix) in [(RAW, "raw"), (FIX, "fix")] {
            write("ntfs_bitmap", &format!("{log}-{suffix}"), mode, &[&input]);
        }
    }
}

/// The parts of a volume that `fuzz_ntfs_bitmap` takes, from pieces with their offsets.
fn volume_input(pieces: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let mut volume = vec![0; 100 * CLUSTER as usize];
    for (offset, bytes) in pieces {
        volume[*offset as usize..][..bytes.len()].copy_from_slice(bytes);
    }
    PARTS
        .iter()
        .flat_map(|&(at, len)| &volume[at as usize..][..len])
        .copied()
        .collect()
}

/// Seeds the pack and blob targets and returns the content of all blobs.
fn seed_packs(paths: &[PathBuf], chunk_size: ChunkSize) -> HashMap<BlobId, Vec<u8>> {
    let mut blobs = HashMap::new();
    for path in paths {
        let pack = fs::read(path).expect("golden pack");
        write("pack", &format!("{}-raw", name(path)), RAW, &[&pack]);
        write("pack", &format!("{}-fix", name(path)), FIX, &[&pack]);
        let records = RecordWalk::new(&pack, chunk_size).expect("a golden pack");
        for (_, record) in records.map_while(Result::ok) {
            seed_blob(&record);
            let content = record.decode().expect("a golden blob");
            blobs.insert(record.info().id, content);
        }
    }
    blobs
}

fn seed_blob(record: &BlobRecord<'_>) {
    let info = record.info();
    let mut bytes = Vec::new();
    record.write_to(&mut bytes);
    let name = info.id.to_string();
    write("blob_decode", &format!("{name}-record"), RAW, &[&bytes]);
    if info.encoding == Encoding::Zstd {
        // Type, raw length, id and stored bytes, taken from their places in the record.
        let stored = &bytes[RECORD_HEADER_LEN..][..info.stored_len as usize];
        let parts = [&bytes[4..5], &bytes[8..12], &bytes[16..48], stored];
        write("blob_decode", &format!("{name}-zstd"), FIX, &parts);
    }
}

fn seed_region_maps(paths: &[PathBuf], blobs: &HashMap<BlobId, Vec<u8>>, chunk_size: ChunkSize) {
    for path in paths {
        let file = fs::read(path).expect("golden manifest");
        let id = ObjectId::from_hex(name(path)).expect("an id as file name");
        let repository = ObjectId::from_bytes(*file[16..].first_chunk().expect("a header"));
        let manifest =
            Manifest::parse(&file, repository, id, chunk_size).expect("a golden manifest");
        for stream in &manifest.content().streams {
            seed_stream_maps(stream, blobs);
        }
    }
}

fn seed_stream_maps(stream: &Stream, blobs: &HashMap<BlobId, Vec<u8>>) {
    let region_len = u64::from(CHUNKS_PER_REGION) * u64::from(CHUNK_SIZE);
    let unit_log2 = stream.allocation_unit.bytes().trailing_zeros() as u8;
    // The first byte is the chunk size selector here.
    let selector = match stream.content {
        StreamContent::AllSectors => ALL_SECTORS,
        StreamContent::UsedUnits | StreamContent::NotStored => 0,
    };
    for (region, map_id) in stream.map_ids.iter().enumerate() {
        let len = (stream.len - region as u64 * region_len).min(region_len);
        let parts = [&[unit_log2][..], &len.to_le_bytes(), &blobs[map_id]];
        write("region_map", &map_id.to_string(), selector, &parts);
    }
}
