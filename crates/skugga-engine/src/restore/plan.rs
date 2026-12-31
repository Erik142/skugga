//! Which parts of the packs a restore reads for a part of the disk, and in which order.

use skugga_format::header::ObjectId;
use skugga_format::pack::PackEntry;

/// From the first to the last byte of a request.
const MAX_SPAN: u64 = 4 << 20;
/// What the records of a request may take once they are decoded.
const MAX_DECODED: u64 = 16 << 20;
/// Bytes that nobody needs are read along up to this length. A hard disk reads about as much in
/// the time of a seek.
const MAX_GAP: u64 = 1 << 20;

/// Where the content of a chunk goes, in bytes from the start of the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) offset: u64,
    pub(super) len: u64,
}

/// A stored chunk, and all places that need it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Record {
    pub(super) entry: PackEntry,
    pub(super) places: Vec<Place>,
}

/// One read of neighbouring records of a pack.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Request {
    pub(super) pack: ObjectId,
    pub(super) start: u64,
    pub(super) end: u64,
    /// Without what is only read along.
    decoded_len: u64,
    /// In the order in which they are in the pack.
    pub(super) records: Vec<Record>,
}

/// A chunk that a pack holds.
#[derive(Debug, Clone, Copy)]
pub(super) struct Stored {
    pub(super) pack: ObjectId,
    pub(super) entry: PackEntry,
    pub(super) place: Place,
}

/// The requests for these chunks, in the order of the packs and of their content.
pub(super) fn requests(mut chunks: Vec<Stored>) -> Vec<Request> {
    chunks.sort_unstable_by_key(|it| (it.pack, it.entry.offset, it.place.offset));
    let mut requests: Vec<Request> = Vec::new();
    for chunk in chunks {
        let last = requests.last_mut();
        if !last.is_some_and(|last| last.join(&chunk)) {
            requests.push(Request::new(&chunk));
        }
    }
    requests
}

impl Request {
    fn new(chunk: &Stored) -> Self {
        let start = chunk.entry.offset.into();
        Self {
            pack: chunk.pack,
            start,
            end: start + chunk.entry.info.record_len(),
            decoded_len: chunk.entry.info.raw_len.into(),
            records: vec![Record::new(chunk)],
        }
    }

    /// Takes the chunk if it fits. It starts at the last record or after it.
    fn join(&mut self, chunk: &Stored) -> bool {
        if chunk.pack != self.pack {
            return false;
        }
        if let Some(last) = self.records.last_mut()
            && last.entry == chunk.entry
        {
            last.places.push(chunk.place);
            return true;
        }
        let start = u64::from(chunk.entry.offset);
        let end = start + chunk.entry.info.record_len();
        let decoded_len = self.decoded_len + u64::from(chunk.entry.info.raw_len);
        // Records only overlap if index files contradict each other. The later one then starts a new request.
        let is_near = start
            .checked_sub(self.end)
            .is_some_and(|gap| gap <= MAX_GAP);
        if !is_near || end - self.start > MAX_SPAN || decoded_len > MAX_DECODED {
            return false;
        }
        self.end = end;
        self.decoded_len = decoded_len;
        self.records.push(Record::new(chunk));
        true
    }

    /// The memory that it needs until all its chunks are written: what is read, and what comes
    /// out of it.
    pub(super) const fn memory(&self) -> u64 {
        self.end - self.start + self.decoded_len
    }
}

impl Record {
    fn new(chunk: &Stored) -> Self {
        Self {
            entry: chunk.entry,
            places: vec![chunk.place],
        }
    }
}

#[cfg(test)]
impl Request {
    /// For tests of what happens to requests.
    pub(super) fn of_one_record() -> Self {
        Self::new(&tests::stored(1, 0, 64 << 10, 64 << 10))
    }
}

#[cfg(test)]
mod tests;
