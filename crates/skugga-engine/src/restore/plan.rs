//! In which order a restore reads the chunks of a part of the disk.

use skugga_repo::read_ahead::{self, Request, Stored};

/// Where the content of a chunk goes, in bytes from the start of the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) offset: u64,
    pub(super) len: u64,
}

/// The requests for these chunks, in the order of the packs and of their content.
pub(super) fn requests(mut chunks: Vec<Stored<Place>>) -> impl Iterator<Item = Request<Place>> {
    chunks.sort_unstable_by_key(|it| (it.pack, it.entry.offset, it.needed_for.offset));
    read_ahead::requests(chunks)
}

#[cfg(test)]
mod tests {
    use skugga_format::blob::{BlobId, BlobInfo, BlobType, Encoding};
    use skugga_format::header::ObjectId;
    use skugga_format::pack::PackEntry;

    use super::*;

    const LEN: u32 = 64 << 10;

    fn stored(pack: u8, offset: u32, place: u64) -> Stored<Place> {
        let info = BlobInfo {
            blob_type: BlobType::Data,
            encoding: Encoding::Raw,
            raw_len: LEN,
            stored_len: LEN,
            id: BlobId::from_bytes([pack; 32]),
        };
        Stored {
            pack: ObjectId::from_bytes([pack; 16]),
            entry: PackEntry { offset, info },
            needed_for: Place {
                offset: place,
                len: LEN.into(),
            },
        }
    }

    /// In disk order, each chunk would be a request.
    #[test]
    fn chunks_are_sorted_by_pack_then_position_then_place() {
        let next = 2 * LEN;
        let sorted = [
            stored(1, 0, 30),
            stored(1, next, 7),
            stored(1, next, 20),
            stored(2, 0, 10),
        ];
        let [a, b, c, d] = sorted;

        let requests: Vec<_> = requests(vec![b, d, c, a]).collect();

        assert_eq!(requests.len(), 2);
        assert_eq!(requests, read_ahead::requests(sorted).collect::<Vec<_>>());
    }
}
