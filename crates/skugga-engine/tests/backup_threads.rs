//! The number of worker threads does not change what is stored (image-backup FR-07).

#[path = "support/backup_content.rs"]
mod backup_content;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
mod images;

use std::collections::BTreeSet;
use std::fs;
use std::num::NonZeroUsize;
use std::path::Path;

use backup_content::{StoredStream, read_streams};
use images::{Image, SECTOR, noise};
use skugga_engine::backup::{Backup, BackupOptions, Control};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_engine::source::MemorySource;
use skugga_format::blob::{BlobId, BlobType};
use skugga_format::config::ChunkSize;
use skugga_format::index::Index;
use skugga_format::region_map::Chunk;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{LocalStorage, ObjectKind, ObjectName, Storage};
use skugga_repo::{CreateOptions, Repository};
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
/// With chunks of 64 KiB, a region map covers 64 MiB.
const REGION: usize = 1024 * CHUNK;
/// Different chunks in [`test_image`] that are not zero.
const DISTINCT: usize = 42;

/// Two partitions, the first with two regions, in which most chunks occur several times: next
/// to each other, further apart, in both regions and in both partitions.
fn test_image() -> Image {
    let distinct: Vec<_> = (0..40).map(|seed| noise(seed, CHUNK)).collect();
    let mut first = vec![0; REGION + 9 * CHUNK + SECTOR];
    for (slot, chunk) in first.as_chunks_mut::<CHUNK>().0.iter_mut().enumerate() {
        match slot {
            0..300 => chunk.copy_from_slice(&distinct[slot / 2 % 40]),
            // Compresses well.
            300..320 => chunk.fill(7),
            1020.. => chunk.copy_from_slice(&distinct[slot % 40]),
            _ => {}
        }
    }
    // The last chunk is short.
    *first.last_mut().unwrap() = 1;
    let second = distinct.concat();
    Image::new(&[first, second])
}

fn back_up(source: &MemorySource, workers: usize) -> (TempDir, Repository, Report) {
    let directory = TempDir::new().unwrap();
    let options = CreateOptions {
        chunk_size: CHUNK as u32,
        target_pack_size: 4 * CHUNK as u32,
        ..CreateOptions::default()
    };
    let repository = Repository::create(directory.path(), &options).unwrap();
    let backup = Backup {
        source,
        repository: &repository,
        options: &BackupOptions::default(),
        control: &Control {
            progress: &|_: Progress| {},
            cancel: &CancelToken::default(),
        },
    };
    let report = backup.run(NonZeroUsize::new(workers).unwrap()).unwrap();
    (directory, repository, report)
}

/// The ids of all data blobs in the packs, as often as they are stored.
fn stored_data(root: &Path, repository: &Repository) -> Vec<BlobId> {
    let chunk_size = ChunkSize::new(CHUNK as u32).unwrap();
    let files = LocalStorage::new(root).list(ObjectKind::Index).unwrap();
    let mut ids = Vec::new();
    for name in files.iter().map(|file| file.name) {
        let ObjectName::Index(id) = name else {
            panic!("{name}");
        };
        let file = fs::read(root.join(name.to_string())).unwrap();
        let index = Index::parse(&file, repository.id(), id, chunk_size).unwrap();
        let entries = index.packs().iter().flat_map(|pack| pack.entries());
        let data = entries.filter(|entry| entry.info.blob_type == BlobType::Data);
        ids.extend(data.map(|entry| entry.info.id));
    }
    ids
}

fn referenced_data(streams: &[StoredStream]) -> BTreeSet<BlobId> {
    let chunks = streams.iter().flat_map(|stored| &stored.chunks);
    chunks
        .filter_map(|chunk| match chunk {
            Chunk::Data(id) => Some(*id),
            Chunk::Unused | Chunk::Zero => None,
        })
        .collect()
}

#[test]
fn result_is_independent_of_thread_count() {
    let image = test_image();
    let source = MemorySource::new(image.bytes.clone());
    let mut results = Vec::new();
    for workers in [1, 2, 16] {
        let (directory, repository, report) = back_up(&source, workers);

        let streams = read_streams(&repository, &report.backup_id);
        assert_eq!(streams.len(), 2);
        for (stored, range) in streams.iter().zip(&image.partitions) {
            let is_equal = stored.bytes == image.bytes[range.clone()];
            assert!(is_equal, "{workers} workers: {range:?}");
        }

        let stored = stored_data(directory.path(), &repository);
        let unique: BTreeSet<_> = stored.iter().copied().collect();
        assert_eq!(stored.len(), DISTINCT, "{workers} workers");
        assert_eq!(unique, referenced_data(&streams), "{workers} workers");
        assert_eq!(unique.len(), DISTINCT, "{workers} workers");
        assert_eq!(report.new_chunks, DISTINCT as u64, "{workers} workers");

        let map_ids = streams.into_iter().map(|stored| stored.stream.map_ids);
        let sizes = (report.new_raw_bytes, report.new_stored_bytes);
        results.push((map_ids.collect::<Vec<_>>(), sizes));
    }

    let map_counts: Vec<_> = results[0].0.iter().map(Vec::len).collect();
    assert_eq!(map_counts, [2, 1]);
    assert_eq!(results[1], results[0], "2 workers and 1");
    assert_eq!(results[2], results[0], "16 workers and 1");
}
