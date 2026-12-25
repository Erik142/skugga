//! A damaged pack header is damage and not a newer format (format.md section 3).

use imgtool_format::blob::{Blob, BlobType};
use imgtool_format::config::ChunkSize;
use imgtool_format::header::{FileHeader, HEADER_LEN, ObjectId};
use imgtool_format::pack::{FOOTER_LEN, PackBuilder, PackOutline};
use imgtool_format::{Feature, FormatError};

/// Positions of the major version, the crypto suite and the incompatible flags.
const MAJOR_VERSION: usize = 8;
const CRYPTO_SUITE: usize = 48;
const INCOMPATIBLE_FLAGS: usize = 52;

fn sample_pack() -> Vec<u8> {
    let header = FileHeader::new(
        ObjectId::from_bytes([0x11; 16]),
        ObjectId::from_bytes([0x22; 16]),
    );
    let mut file = Vec::new();
    let mut builder = PackBuilder::start(header, &mut file);
    let blob = Blob::new(BlobType::Data, b"content", ChunkSize::DEFAULT).unwrap();
    builder.append(&blob.compress(), &mut file).unwrap();
    builder.finish(&mut file);
    file
}

fn parse(file: &[u8]) -> Result<(), FormatError> {
    let header = file.first_chunk().unwrap();
    let footer = file.last_chunk::<FOOTER_LEN>().unwrap();
    let outline = PackOutline::parse(header, footer, file.len() as u64)?;
    let range = outline.directory_range();
    let directory = &file[range.start as usize..range.end as usize];
    outline.entries(directory, ChunkSize::DEFAULT).map(drop)
}

/// Computes the footer hash again, as the writer of a newer format would.
fn rehashed(mut file: Vec<u8>) -> Vec<u8> {
    let footer = file.len() - FOOTER_LEN;
    let directory = u64::from_le_bytes(file[footer..footer + 8].try_into().unwrap()) as usize;
    let hash_at = file.len() - 40;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&file[..HEADER_LEN]);
    hasher.update(&file[directory..hash_at]);
    file[hash_at..hash_at + 32].copy_from_slice(hasher.finalize().as_bytes());
    file
}

#[test]
fn flipped_header_bit_is_corrupt() {
    for position in [MAJOR_VERSION, CRYPTO_SUITE, INCOMPATIBLE_FLAGS] {
        let mut file = sample_pack();
        file[position] ^= 0x04;
        let error = parse(&file);
        let is_corrupt = matches!(error, Err(FormatError::Corrupt { .. }));
        assert!(is_corrupt, "byte {position}: {error:?}");
    }
}

#[test]
fn newer_header_with_a_matching_hash_is_unsupported() {
    let mut file = sample_pack();
    file[MAJOR_VERSION] = 2;
    let what = Feature::MajorVersion(2);
    let result = parse(&rehashed(file));
    assert_eq!(result, Err(FormatError::Unsupported { what }));
}

#[test]
fn newer_header_without_the_footer_marker_is_unsupported() {
    let mut file = sample_pack();
    file[MAJOR_VERSION] = 2;
    *file.last_mut().unwrap() ^= 1;
    let what = Feature::MajorVersion(2);
    assert_eq!(parse(&file), Err(FormatError::Unsupported { what }));
}
