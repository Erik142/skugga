//! What Windows answers about disks and volumes. Kept apart from the calls, so that the rules are
//! tested on every system. An answer that was cut off, or that contradicts itself, is an error.

use std::io;

/// The bytes that a query returned. What lies beyond them is an error and not a zero.
pub(crate) struct Answer(pub(crate) Vec<u8>);

impl Answer {
    pub(crate) fn bytes<const N: usize>(&self, at: usize) -> io::Result<[u8; N]> {
        let rest = self.0.get(at..).and_then(<[u8]>::first_chunk);
        rest.copied().ok_or_else(too_short)
    }

    pub(crate) fn u32(&self, at: usize) -> io::Result<u32> {
        self.bytes(at).map(u32::from_ne_bytes)
    }

    /// A position or size, which Windows keeps as a signed number.
    pub(crate) fn length(&self, at: usize) -> io::Result<u64> {
        let length = self.bytes(at).map(i64::from_ne_bytes)?;
        u64::try_from(length).map_err(io::Error::other)
    }

    /// The text at the position that is stored at `field`. Position 0 means that there is none.
    pub(crate) fn text(&self, field: usize) -> io::Result<Option<String>> {
        let at = usize::try_from(self.u32(field)?).map_err(io::Error::other)?;
        if at == 0 {
            return Ok(None);
        }
        let rest = self.0.get(at..).ok_or_else(too_short)?;
        let end = rest.iter().position(|&byte| byte == 0);
        let text = &rest[..end.ok_or_else(too_short)?];
        // One character for each byte, so that two different texts never look the same.
        Ok(Some(text.iter().copied().map(char::from).collect()))
    }
}

fn too_short() -> io::Error {
    io::Error::other("the answer is too short")
}

/// A part of a volume, in bytes from the start of its disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolumeExtent {
    pub disk: u32,
    pub offset: u64,
    pub len: u64,
}

/// What NTFS says about a volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NtfsVolume {
    /// In bytes.
    pub cluster_size: u32,
    pub cluster_count: u64,
}

/// A part of the bitmap of used clusters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitmapPiece {
    /// The cluster of the first bit. Windows may start before the one it was asked for.
    pub first_cluster: u64,
    /// How many clusters the volume has from `first_cluster` on, also if `bits` has fewer.
    pub clusters_left: u64,
    /// One bit for each cluster, least significant bit first. A set bit means used. Bits after
    /// the last cluster have no meaning.
    pub bits: Vec<u8>,
}

/// Where the fields of the structures of Windows are. The calls check that against the headers.
pub(crate) mod at {
    /// `VOLUME_DISK_EXTENTS`. The number of extents comes first.
    pub(crate) const EXTENTS: usize = 8;
    /// `DISK_EXTENT`. The number of the disk comes first.
    pub(crate) const EXTENT_OFFSET: usize = 8;
    pub(crate) const EXTENT_LEN: usize = 16;
    pub(crate) const EXTENT_SIZE: usize = 24;

    /// `NTFS_VOLUME_DATA_BUFFER`.
    pub(crate) const SECTOR_COUNT: usize = 8;
    pub(crate) const CLUSTER_COUNT: usize = 16;
    pub(crate) const SECTOR_SIZE: usize = 40;
    pub(crate) const CLUSTER_SIZE: usize = 44;

    /// `VOLUME_BITMAP_BUFFER`. The first cluster comes first.
    pub(crate) const CLUSTERS_LEFT: usize = 8;
    pub(crate) const BITS: usize = 16;
}

/// From a `VOLUME_DISK_EXTENTS`.
pub(crate) fn extents(answer: &Answer) -> io::Result<Vec<VolumeExtent>> {
    let count = usize::try_from(answer.u32(0)?).map_err(io::Error::other)?;
    let extent = |index| {
        let start = at::EXTENTS + index * at::EXTENT_SIZE;
        let extent = VolumeExtent {
            disk: answer.u32(start)?,
            offset: answer.length(start + at::EXTENT_OFFSET)?,
            len: answer.length(start + at::EXTENT_LEN)?,
        };
        Ok(extent)
    };
    (0..count).map(extent).collect()
}

/// From an `NTFS_VOLUME_DATA_BUFFER`.
pub(crate) fn ntfs_volume(answer: &Answer) -> io::Result<NtfsVolume> {
    let volume = NtfsVolume {
        cluster_size: answer.u32(at::CLUSTER_SIZE)?,
        cluster_count: answer.length(at::CLUSTER_COUNT)?,
    };
    let sector_size = answer.u32(at::SECTOR_SIZE)?;
    // Neither product can overflow.
    let sectors = u128::from(answer.length(at::SECTOR_COUNT)?) * u128::from(sector_size);
    let clusters = u128::from(volume.cluster_count) * u128::from(volume.cluster_size);
    if clusters == 0 || clusters > sectors {
        return Err(io::Error::other("the clusters do not fit the sectors"));
    }
    Ok(volume)
}

/// From a `VOLUME_BITMAP_BUFFER`. `max_len` is how many bytes of the bitmap there was room for.
pub(crate) fn bitmap_piece(answer: &Answer, max_len: usize) -> io::Result<BitmapPiece> {
    let first_cluster = answer.length(0)?;
    let clusters_left = answer.length(at::CLUSTERS_LEFT)?;
    let len = usize::try_from(clusters_left.div_ceil(8)).map_err(io::Error::other)?;
    let bits = answer.0.get(at::BITS..);
    // Windows may add bytes after the last cluster.
    let bits = bits.and_then(|bits| bits.get(..len.min(max_len)));
    Ok(BitmapPiece {
        first_cluster,
        clusters_left,
        bits: bits.ok_or_else(too_short)?.to_vec(),
    })
}

/// The numbers of the disks among the names of all devices. Each name ends with a zero, and the
/// last one with another.
pub(crate) fn disk_numbers(names: &[u16]) -> io::Result<Vec<u32>> {
    if !names.ends_with(&[0, 0]) {
        return Err(too_short());
    }
    let names = names.split(|&unit| unit == 0).map(String::from_utf16_lossy);
    let number = |name: String| name.strip_prefix("PhysicalDrive")?.parse().ok();
    let mut numbers: Vec<_> = names.filter_map(number).collect();
    numbers.sort_unstable();
    Ok(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer of `len` bytes with these fields. All else is zero.
    fn answer(len: usize, fields: &[(usize, &[u8])]) -> Answer {
        let mut bytes = vec![0; len];
        for (at, value) in fields {
            bytes[*at..at + value.len()].copy_from_slice(value);
        }
        Answer(bytes)
    }

    /// Whether every answer that ends before the end of this one is refused.
    fn needs_every_byte<T>(answer: &Answer, read: impl Fn(&Answer) -> io::Result<T>) -> bool {
        (0..answer.0.len()).all(|end| read(&Answer(answer.0[..end].to_vec())).is_err())
    }

    #[test]
    fn length_that_is_negative_or_cut_off_is_an_error() {
        let mut negative = Answer(vec![0xFF; 8]);
        assert!(negative.length(0).is_err());
        negative.0.pop();
        assert!(negative.length(0).is_err());
    }

    #[test]
    fn text_without_an_end_is_an_error() {
        let whole = answer(7, &[(0, &4_u32.to_ne_bytes()), (4, b"A\xE5\0")]);
        assert_eq!(whole.text(0).unwrap().unwrap(), "A\u{e5}");
        assert!(needs_every_byte(&whole, |answer| answer.text(0)));
        assert_eq!(answer(4, &[]).text(0).unwrap(), None);
    }

    fn two_extents(offset: i64, len: i64) -> Answer {
        let fields: [(usize, &[u8]); 5] = [
            (0, &2_u32.to_ne_bytes()),
            (8, &7_u32.to_ne_bytes()),
            (32, &9_u32.to_ne_bytes()),
            (40, &offset.to_ne_bytes()),
            (48, &len.to_ne_bytes()),
        ];
        answer(56, &fields)
    }

    #[test]
    fn every_part_of_a_volume_has_its_place() {
        let whole = two_extents(1 << 20, 3 << 40);
        let extent = |disk, offset, len| VolumeExtent { disk, offset, len };
        let expected = [extent(7, 0, 0), extent(9, 1 << 20, 3 << 40)];
        assert_eq!(extents(&whole).unwrap(), expected);
        assert!(needs_every_byte(&whole, extents));
        for (offset, len) in [(-1, 1), (1, -1)] {
            assert!(extents(&two_extents(offset, len)).is_err());
        }
    }

    /// A volume with sectors of 512 bytes.
    fn ntfs(sectors: i64, clusters: i64, cluster_size: u32) -> Answer {
        let fields: [(usize, &[u8]); 4] = [
            (8, &sectors.to_ne_bytes()),
            (16, &clusters.to_ne_bytes()),
            (40, &512_u32.to_ne_bytes()),
            (44, &cluster_size.to_ne_bytes()),
        ];
        answer(48, &fields)
    }

    #[test]
    fn clusters_of_a_volume_fit_its_sectors() {
        // The last sectors are less than a cluster.
        let whole = ntfs(807, 100, 4096);
        let expected = NtfsVolume {
            cluster_size: 4096,
            cluster_count: 100,
        };
        assert_eq!(ntfs_volume(&whole).unwrap(), expected);
        assert!(needs_every_byte(&whole, ntfs_volume));
        for (sectors, clusters, cluster_size) in [
            (799, 100, 4096),
            (-1, 100, 4096),
            (800, -1, 4096),
            (800, 0, 4096),
            (800, 100, 0),
            (0, 100, 4096),
            (800, i64::MAX, u32::MAX),
        ] {
            let result = ntfs_volume(&ntfs(sectors, clusters, cluster_size));
            assert!(result.is_err(), "{sectors} {clusters} {cluster_size}");
        }
    }

    fn bitmap(first: i64, left: i64, bits: &[u8]) -> Answer {
        let fields: [(usize, &[u8]); 3] = [
            (0, &first.to_ne_bytes()),
            (8, &left.to_ne_bytes()),
            (16, bits),
        ];
        answer(16 + bits.len(), &fields)
    }

    #[test]
    fn bitmap_ends_with_the_last_cluster_or_the_room() {
        const BITS: [u8; 4] = [1, 2, 3, 4];
        for (clusters, room, expected) in [
            (32, 4, 4),
            // Windows has more than there was room for.
            (33, 4, 4),
            (i64::MAX, 4, 4),
            (25, 4, 4),
            // Windows has added bytes.
            (24, 4, 3),
            (1, 4, 1),
            (0, 4, 0),
            (32, 2, 2),
        ] {
            let piece = bitmap_piece(&bitmap(64, clusters, &BITS), room).unwrap();
            let expected = BitmapPiece {
                first_cluster: 64,
                clusters_left: clusters.cast_unsigned(),
                bits: BITS[..expected].to_vec(),
            };
            assert_eq!(piece, expected, "{clusters} clusters, room for {room}");
        }
    }

    #[test]
    fn bitmap_that_is_cut_off_or_negative_is_an_error() {
        let whole = bitmap(0, 32, &[1, 2, 3, 4]);
        for room in [4, 5] {
            assert!(needs_every_byte(&whole, |answer| bitmap_piece(
                answer, room
            )));
        }
        for (first, left) in [(-1, 32), (0, -1)] {
            assert!(bitmap_piece(&bitmap(first, left, &[0; 4]), 4).is_err());
        }
    }

    #[test]
    fn disks_are_found_among_all_devices() {
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        let names = units(
            "C:\0PhysicalDrive10\0NUL\0PhysicalDrive2\0PhysicalDrive\0PhysicalDriveX\0\
             MyPhysicalDrive3\0PhysicalDrive4294967296\0\0",
        );
        assert_eq!(disk_numbers(&names).unwrap(), [2, 10]);
        assert_eq!(disk_numbers(&units("C:\0\0")).unwrap(), []);
        for cut_off in ["", "\0", "PhysicalDrive1", "PhysicalDrive1\0"] {
            assert!(disk_numbers(&units(cut_off)).is_err(), "{cut_off:?}");
        }
    }
}
