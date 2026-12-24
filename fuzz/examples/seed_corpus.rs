//! Writes seed inputs for every fuzz target into `fuzz/corpus`, from the golden repository.
//! The input layouts are described in the targets.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use imgtool_format::blob::{BlobId, BlobRecord, Encoding, RECORD_HEADER_LEN};
use imgtool_format::config::ChunkSize;
use imgtool_format::header::{ObjectId, TRAILER_LEN};
use imgtool_format::manifest::{Manifest, Stream, StreamContent};
use imgtool_format::pack::RecordWalk;
use imgtool_format::region_map::CHUNKS_PER_REGION;

const RAW: u8 = 0;
const FIX: u8 = 1;
/// Tells `fuzz_region_map` that the stream holds all sectors.
const ALL_SECTORS: u8 = 0x80;
/// The chunk size of the golden repository, which the targets select with 0.
const CHUNK_SIZE: u32 = 64 << 10;

fn main() {
    let golden =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/imgtool-repo/tests/data/golden");
    let chunk_size = ChunkSize::new(CHUNK_SIZE).expect("a valid chunk size");

    seed_sealed("config", &[golden.join("repo.cfg")]);
    seed_sealed("index", &files(&golden.join("index")));
    seed_sealed("tombstone", &files(&golden.join("tombstones")));
    let manifests = files(&golden.join("manifests"));
    seed_sealed("manifest", &manifests);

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
