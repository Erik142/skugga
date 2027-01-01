//! Objects of a newer format version, and backups with parts that could not be read
//! (format-freeze FR-14, FR-16).

#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "../../skugga-engine/tests/support/images.rs"]
mod images;
#[allow(dead_code, reason = "shared with other tests")]
mod support;

use std::fs;
use std::path::PathBuf;

use images::{Image, noise};
use skugga_format::blob::{BlobId, BlobType};
use skugga_format::config::ChunkSize;
use skugga_format::header::{HEADER_LEN, ObjectId, TRAILER_LEN, seal};
use skugga_format::manifest::{Manifest, ManifestContent, UnreadableRange, UnreadableRanges};
use skugga_format::pack::FOOTER_LEN;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::ObjectName;
use support::{CHUNK, Run, Workspace};

/// Positions in the file header.
const MINOR_VERSION: usize = 10;
const INCOMPATIBLE_FLAGS: usize = 52;
/// Position of the kind of the first chunk in a region map.
const FIRST_KIND: usize = 16;

fn id(byte: u8) -> ObjectId {
    ObjectId::from_bytes([byte; 16])
}

/// A repository with the backup of an image, and its content.
fn back_up(image: &Image) -> (Workspace, ManifestContent) {
    let workspace = Workspace::new();
    let init = workspace.run([&"init", &"--chunk-size", &"65536"]);
    init.succeeded();
    let image = workspace.file("disk.img", &image.bytes);
    workspace.run([&"backup", &image]).succeeded();
    let repository = open(&workspace);
    let backup = repository.backups().unwrap().valid.remove(0).id;
    let content = repository.manifest(&backup).unwrap().content().clone();
    (workspace, content)
}

fn open(workspace: &Workspace) -> Repository {
    Repository::open(&workspace.repo()).unwrap()
}

/// Adds a backup that no program of this version would write.
fn write_manifest(workspace: &Workspace, id: ObjectId, content: ManifestContent, minor: u8) {
    let chunk_size = ChunkSize::new(CHUNK as u32).unwrap();
    let manifest = Manifest::new(open(workspace).id(), id, content, chunk_size).unwrap();
    let mut file = manifest.encode();
    file.truncate(file.len() - TRAILER_LEN);
    file[MINOR_VERSION] = minor;
    seal(&mut file);
    let name = ObjectName::Manifest(id).to_string();
    fs::write(workspace.repo().join(name), file).unwrap();
}

/// Stores a copy of the first region map in which the first chunk has a kind that this version
/// does not know. Commits another backup for that.
fn store_newer_map(workspace: &Workspace, content: &ManifestContent) -> BlobId {
    let repository = open(workspace);
    let map_id = &content.streams[0].map_ids[0];
    let mut map = repository.reader().unwrap().read_blob(map_id).unwrap();
    map[FIRST_KIND] = 3;
    let cancel = CancelToken::default();
    let mut session = repository.start_session(&Default::default()).unwrap();
    let newer = session.put(BlobType::Map, &map, &cancel).unwrap();
    session.commit(content.clone(), &cancel).unwrap();
    newer
}

fn target(workspace: &Workspace) -> PathBuf {
    workspace.repo().with_file_name("restored.img")
}

fn has_line(run: &Run, start: &str) -> bool {
    run.stdout.lines().any(|line| line.starts_with(start))
}

#[test]
fn newer_region_map_is_unsupported() {
    // Backups are checked in the order of their ids.
    for (newer, own) in [(id(1), id(2)), (id(2), id(1))] {
        let (workspace, mut content) = back_up(&Image::new(&[noise(1, 3 * CHUNK)]));
        content.streams[0].map_ids[0] = store_newer_map(&workspace, &content);
        write_manifest(&workspace, newer, content.clone(), 1);
        write_manifest(&workspace, own, content, 0);

        let run = workspace.run([&"verify"]);
        assert_eq!(run.code, Some(3), "{run:?}");
        assert!(
            has_line(&run, &format!("unsupported  manifests/{newer}")),
            "{run:?}"
        );
        assert!(
            has_line(&run, &format!("damaged  manifests/{own}")),
            "{run:?}"
        );

        let run = workspace.run([&"verify", &newer.to_string()]);
        assert_eq!(run.code, Some(1), "{run:?}");
        assert!(!has_line(&run, "damaged"), "{run:?}");

        for (backup, code) in [(newer, 1), (own, 3)] {
            let run = workspace.run([&"restore", &backup.to_string(), &target(&workspace)]);
            assert_eq!(run.code, Some(code), "{backup}: {run:?}");
            assert!(!target(&workspace).exists(), "{backup}");
        }
    }
}

/// The source kind in a manifest: after the header of the file and that of the first section, and
/// the creation time.
const SOURCE_KIND: usize = HEADER_LEN + 16 + 8;

/// format-freeze AC-03.
#[test]
fn reserved_source_kind_of_a_newer_version_is_unsupported() {
    for (minor, label, code) in [(1, "unsupported", 1), (0, "damaged", 3)] {
        let (workspace, content) = back_up(&Image::new(&[noise(1, CHUNK)]));
        write_manifest(&workspace, id(1), content, minor);
        let name = ObjectName::Manifest(id(1)).to_string();
        let path = workspace.repo().join(&name);
        let mut file = fs::read(&path).unwrap();
        file.truncate(file.len() - TRAILER_LEN);
        file[SOURCE_KIND] = 2;
        seal(&mut file);
        fs::write(path, file).unwrap();

        let run = workspace.run([&"list"]);
        assert_eq!(run.code, Some(code), "{run:?}");
        assert!(has_line(&run, &format!("{label}  {name}  ")), "{run:?}");
        assert_eq!(run.stdout.contains("damaged"), minor == 0, "{run:?}");
    }
}

/// Sets an unknown incompatible flag in the header of the largest pack, as a later version would.
/// Returns its path and where its directory starts.
fn flag_pack(workspace: &Workspace) -> (PathBuf, usize) {
    let directories = fs::read_dir(workspace.repo().join("packs")).unwrap();
    let files = directories.flat_map(|dir| fs::read_dir(dir.unwrap().path()).unwrap());
    let packs = files.map(|file| file.unwrap().path());
    let pack = packs.max_by_key(|path| fs::metadata(path).unwrap().len());
    let pack = pack.unwrap();

    let mut file = fs::read(&pack).unwrap();
    file[INCOMPATIBLE_FLAGS] = 1;
    let footer = file.len() - FOOTER_LEN;
    let directory = u64::from_le_bytes(file[footer..][..8].try_into().unwrap()) as usize;
    let hash_at = footer + 24;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&file[..HEADER_LEN]);
    hasher.update(&file[directory..hash_at]);
    file[hash_at..][..32].copy_from_slice(hasher.finalize().as_bytes());
    fs::write(&pack, file).unwrap();
    (pack, directory)
}

fn tombstones(workspace: &Workspace) -> usize {
    match fs::read_dir(workspace.repo().join("tombstones")) {
        Ok(files) => files.count(),
        Err(_) => 0,
    }
}

#[test]
fn pack_with_unknown_flag_is_not_damaged() {
    for (is_damaged, label, code) in [(false, "unsupported", 1), (true, "damaged", 3)] {
        let (workspace, _) = back_up(&Image::new(&[noise(1, 3 * CHUNK)]));
        let (pack, directory) = flag_pack(&workspace);
        if is_damaged {
            let mut file = fs::read(&pack).unwrap();
            file[directory] ^= 1;
            fs::write(&pack, file).unwrap();
        }

        for retire in [false, true] {
            let run = match retire {
                false => workspace.run([&"verify"]),
                true => workspace.run([&"verify", &"--retire-damaged"]),
            };
            assert_eq!(run.code, Some(code), "{run:?}");
            assert!(has_line(&run, &format!("{label}  packs/")), "{run:?}");
            let says_damaged = run.stderr.contains("damaged");
            assert_eq!(says_damaged, is_damaged, "{run:?}");
        }
        assert_eq!(tombstones(&workspace), usize::from(is_damaged), "{label}");
    }
}

/// Offsets and lengths of what could not be read, by partition.
const GAPS: [&[(u64, u64)]; 3] = [&[(1024, 512), (8192, 4096)], &[(512, 1024)], &[]];

/// An image of three partitions with zeros in [`GAPS`].
fn image_with_gaps() -> Image {
    let partitions = (1..).zip(GAPS).map(|(seed, gaps)| {
        let mut bytes = noise(seed, 2 * CHUNK);
        for &(offset, len) in gaps {
            bytes[offset as usize..][..len as usize].fill(0);
        }
        bytes
    });
    Image::new(&partitions.collect::<Vec<_>>())
}

/// Adds the sections for [`GAPS`].
fn record_gaps(content: &mut ManifestContent) {
    for (stream, gaps) in content.streams.iter().zip(GAPS) {
        let range = |&(offset, len)| UnreadableRange { offset, len };
        let ranges: Vec<_> = gaps.iter().map(range).collect();
        if !ranges.is_empty() {
            content.unreadable.push(UnreadableRanges {
                stream_index: stream.index,
                ranges,
            });
        }
    }
}

#[test]
fn restore_warns_of_unreadable_ranges() {
    let image = image_with_gaps();
    let (workspace, mut content) = back_up(&image);
    record_gaps(&mut content);
    let backup = id(1);
    write_manifest(&workspace, backup, content, 0);

    let list = workspace.run([&"list"]).succeeded();
    let marked = list.stdout.lines().filter(|it| it.contains("unreadable"));
    let [line] = marked.collect::<Vec<_>>()[..] else {
        panic!("{list:?}");
    };
    assert!(line.starts_with(&backup.to_string()), "{line}");
    assert!(line.contains("  5632 bytes unreadable  "), "{line}");

    let run = workspace.run([&"restore", &backup.to_string(), &target(&workspace)]);
    let run = run.succeeded();
    let warnings = run.stderr.lines().filter(|it| it.starts_with("warning"));
    let expected = [(1, 4608), (2, 1024)].map(|(number, bytes)| {
        format!(
            "warning: partition {number}: {bytes} bytes could not be read when the backup was \
             made and are zeros now: partition {number}"
        )
    });
    assert_eq!(warnings.collect::<Vec<_>>(), expected);
    let restored = fs::read(target(&workspace)).unwrap();
    for partition in &image.partitions {
        assert!(restored[partition.clone()] == image.bytes[partition.clone()]);
    }
}
