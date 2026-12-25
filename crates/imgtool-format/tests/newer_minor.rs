//! A newer minor version may add values that this version does not know, so a payload that it
//! cannot read is unsupported and not damaged (format.md section 10).

use imgtool_format::config::{ChunkSize, Config};
use imgtool_format::header::{FileHeader, FileKind, ObjectId, seal};
use imgtool_format::index::Index;
use imgtool_format::manifest::Manifest;
use imgtool_format::tombstone::Tombstone;
use imgtool_format::{Feature, FormatError};

const REPOSITORY: ObjectId = ObjectId::from_bytes([0x11; 16]);
const OBJECT: ObjectId = ObjectId::from_bytes([0x22; 16]);

/// A file of this minor version with a payload that none of the parsers accepts.
fn sealed(kind: FileKind, object: ObjectId, minor_version: u16) -> Vec<u8> {
    let header = FileHeader {
        minor_version,
        ..FileHeader::new(REPOSITORY, object)
    };
    let mut file = header.encode(kind).to_vec();
    file.extend_from_slice(&[1]);
    seal(&mut file);
    file
}

fn parse(kind: FileKind, minor_version: u16) -> Option<FormatError> {
    let chunk_size = ChunkSize::DEFAULT;
    let object = match kind {
        FileKind::Config => REPOSITORY,
        _ => OBJECT,
    };
    let file = sealed(kind, object, minor_version);
    match kind {
        FileKind::Config => Config::parse(&file).err(),
        FileKind::Index => Index::parse(&file, REPOSITORY, OBJECT, chunk_size).err(),
        FileKind::Manifest => Manifest::parse(&file, REPOSITORY, OBJECT, chunk_size).err(),
        FileKind::Tombstone => Tombstone::parse(&file, REPOSITORY, OBJECT).err(),
        FileKind::Pack => unreachable!("packs have no trailer"),
    }
}

const SEALED: [FileKind; 4] = [
    FileKind::Config,
    FileKind::Index,
    FileKind::Manifest,
    FileKind::Tombstone,
];

#[test]
fn unreadable_payload_of_a_newer_minor_version_is_unsupported() {
    let what = Feature::MinorVersion(3);
    for kind in SEALED {
        let error = parse(kind, 3);
        assert_eq!(error, Some(FormatError::Unsupported { what }), "{kind:?}");
    }
}

#[test]
fn unreadable_payload_of_this_minor_version_is_corrupt() {
    for kind in SEALED {
        let error = parse(kind, 0);
        let is_corrupt = matches!(error, Some(FormatError::Corrupt { .. }));
        assert!(is_corrupt, "{kind:?}: {error:?}");
    }
}

#[test]
fn file_of_another_object_stays_corrupt() {
    let file = sealed(FileKind::Tombstone, REPOSITORY, 3);
    let error = Tombstone::parse(&file, REPOSITORY, OBJECT).err();
    assert!(
        matches!(error, Some(FormatError::Corrupt { .. })),
        "{error:?}"
    );
}
