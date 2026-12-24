//! Builds the parts of an NTFS volume that lead to `$Bitmap`.
//!
//! Like the boot sector builder, it shares no code with the parser.

use crate::ntfs_builder::Boot;

const STANDARD_INFORMATION: u32 = 0x10;
const DATA: u32 = 0x80;
const END: u32 = 0xFFFF_FFFF;
const BITMAP_RECORD: usize = 6;

/// First cluster and number of clusters.
pub type Run = (u64, u64);

#[derive(Debug, Clone)]
pub struct Volume {
    pub boot: Boot,
    pub cluster_size: usize,
    pub record_size: usize,
    pub mft: Vec<Run>,
    pub bitmap: Vec<Run>,
}

impl Volume {
    /// The boot sector and `$MFT`, as pieces with their offsets in the volume.
    pub fn metadata(&self) -> Vec<(u64, Vec<u8>)> {
        let mut mft = vec![0; self.record_size * (BITMAP_RECORD + 1)];
        mft[..self.record_size].copy_from_slice(&self.file_record(&self.mft));
        mft[self.record_size * BITMAP_RECORD..].copy_from_slice(&self.file_record(&self.bitmap));

        let mut pieces = self.place(&self.mft, &mft);
        pieces.push((0, self.boot.build().to_vec()));
        pieces
    }

    /// Distributes the content of a file over its runs.
    pub fn place(&self, runs: &[Run], content: &[u8]) -> Vec<(u64, Vec<u8>)> {
        runs.iter()
            .flat_map(|&(start, len)| start..start + len)
            .zip(content.chunks(self.cluster_size))
            .map(|(cluster, bytes)| (cluster * self.cluster_size as u64, bytes.to_vec()))
            .collect()
    }

    /// A file record with an unnamed data attribute in `runs`.
    fn file_record(&self, runs: &[Run]) -> Vec<u8> {
        let blocks = self.record_size / 512;
        let attributes = (48 + 2 * (blocks + 1)).next_multiple_of(8);
        let mut record = vec![0; attributes];
        record[..4].copy_from_slice(b"FILE");
        record[4..6].copy_from_slice(&48_u16.to_le_bytes());
        record[6..8].copy_from_slice(&(blocks as u16 + 1).to_le_bytes());
        record[20..22].copy_from_slice(&(attributes as u16).to_le_bytes());
        // In use.
        record[22] = 1;

        // A resident attribute with 48 bytes of content.
        let mut information = vec![0; 72];
        information[..4].copy_from_slice(&STANDARD_INFORMATION.to_le_bytes());
        information[4] = 72;
        information[16] = 48;
        information[20] = 24;
        record.extend(information);
        record.extend(self.data_attribute(runs));
        record.extend(END.to_le_bytes());
        record.extend([0; 4]);

        let used = record.len() as u32;
        record[24..28].copy_from_slice(&used.to_le_bytes());
        record[28..32].copy_from_slice(&(self.record_size as u32).to_le_bytes());
        assert!(record.len() <= self.record_size, "too many runs");
        record.resize(self.record_size, 0);
        protect(&mut record);
        record
    }

    fn data_attribute(&self, runs: &[Run]) -> Vec<u8> {
        let clusters: u64 = runs.iter().map(|&(_, len)| len).sum();
        let size = clusters * self.cluster_size as u64;
        let mut attribute = vec![0; 64];
        attribute[..4].copy_from_slice(&DATA.to_le_bytes());
        attribute[8] = 1;
        attribute[24..32].copy_from_slice(&(clusters - 1).to_le_bytes());
        attribute[32] = 64;
        for offset in [40, 48, 56] {
            attribute[offset..offset + 8].copy_from_slice(&size.to_le_bytes());
        }
        attribute.extend(encode_runs(runs));
        attribute.resize(attribute.len().next_multiple_of(8), 0);
        let len = attribute.len() as u32;
        attribute[4..8].copy_from_slice(&len.to_le_bytes());
        attribute
    }
}

fn encode_runs(runs: &[Run]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut previous = 0;
    for &(start, len) in runs {
        let len = shortest(len as i64);
        let distance = shortest(start as i64 - previous);
        out.push((distance.len() << 4 | len.len()) as u8);
        out.extend(len);
        out.extend(distance);
        previous = start as i64;
    }
    out.push(0);
    out
}

/// The fewest bytes that keep the value and its sign.
fn shortest(value: i64) -> Vec<u8> {
    let len = (1..8)
        .find(|len| (-1_i64 << (8 * len - 1)..1 << (8 * len - 1)).contains(&value))
        .unwrap_or(8);
    value.to_le_bytes()[..len].to_vec()
}

/// Replaces the last two bytes of each 512 with a check value and keeps the original ones.
fn protect(record: &mut [u8]) {
    const CHECK: [u8; 2] = [0x5A, 0xC3];
    record[48..50].copy_from_slice(&CHECK);
    for block in 0..record.len() / 512 {
        let last = block * 512 + 510;
        let kept = 50 + 2 * block;
        record.copy_within(last..last + 2, kept);
        record[last..last + 2].copy_from_slice(&CHECK);
    }
}
