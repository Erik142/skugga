//! Which parts of the packs are read in one go.

use std::iter::Peekable;

use skugga_format::header::ObjectId;
use skugga_format::pack::PackEntry;

/// From the first to the last byte of a request.
const MAX_SPAN: u64 = 4 << 20;
/// What the records of a request may take once they are decoded.
const MAX_DECODED: u64 = 16 << 20;
/// Bytes that nobody needs are read along up to this length. A hard disk reads about as much in
/// the time of a seek.
const MAX_GAP: u64 = 1 << 20;

/// A blob that a pack holds, and what it is needed for.
#[derive(Debug, Clone, Copy)]
pub struct Stored<T> {
    pub pack: ObjectId,
    pub entry: PackEntry,
    pub needed_for: T,
}

/// A stored blob, and everything that it is needed for.
#[derive(Debug, PartialEq, Eq)]
pub struct Record<T> {
    pub entry: PackEntry,
    pub needed_for: Vec<T>,
}

/// One read of neighbouring records of a pack.
#[derive(Debug, PartialEq, Eq)]
pub struct Request<T> {
    pub(super) pack: ObjectId,
    pub(super) start: u64,
    pub(super) end: u64,
    /// Without what is only read along.
    decoded_len: u64,
    /// In the order in which they are in the pack.
    pub(super) records: Vec<Record<T>>,
}

/// Joins blobs that follow each other closely enough, in the order in which they come. They
/// should be sorted by pack and position. Takes from `blobs` only what the next request needs.
pub fn requests<T>(blobs: impl IntoIterator<Item = Stored<T>>) -> impl Iterator<Item = Request<T>> {
    Requests {
        blobs: blobs.into_iter().peekable(),
    }
}

struct Requests<I: Iterator> {
    blobs: Peekable<I>,
}

impl<T, I: Iterator<Item = Stored<T>>> Iterator for Requests<I> {
    type Item = Request<T>;

    fn next(&mut self) -> Option<Request<T>> {
        let mut request = Request::new(self.blobs.next()?);
        while let Some(blob) = self.blobs.next_if(|blob| request.has_room_for(blob)) {
            request.add(blob);
        }
        Some(request)
    }
}

impl<T> Request<T> {
    fn new(blob: Stored<T>) -> Self {
        let start = blob.entry.offset.into();
        Self {
            pack: blob.pack,
            start,
            end: start + blob.entry.info.record_len(),
            decoded_len: blob.entry.info.raw_len.into(),
            records: vec![Record::new(blob)],
        }
    }

    fn is_last(&self, blob: &Stored<T>) -> bool {
        self.records
            .last()
            .is_some_and(|last| last.entry == blob.entry)
    }

    fn has_room_for(&self, blob: &Stored<T>) -> bool {
        if blob.pack != self.pack {
            return false;
        }
        if self.is_last(blob) {
            return true;
        }
        let start = u64::from(blob.entry.offset);
        let end = start + blob.entry.info.record_len();
        // Records only overlap if index files contradict each other. The later one then starts a
        // new request.
        let gap = start.checked_sub(self.end);
        gap.is_some_and(|gap| gap <= MAX_GAP)
            && end - self.start <= MAX_SPAN
            && self.decoded_len + u64::from(blob.entry.info.raw_len) <= MAX_DECODED
    }

    /// Only for a blob that it has room for.
    fn add(&mut self, blob: Stored<T>) {
        if let Some(last) = self.records.last_mut()
            && last.entry == blob.entry
        {
            last.needed_for.push(blob.needed_for);
            return;
        }
        self.end = u64::from(blob.entry.offset) + blob.entry.info.record_len();
        self.decoded_len += u64::from(blob.entry.info.raw_len);
        self.records.push(Record::new(blob));
    }

    /// The memory that it needs until all its records were used: what is read, and what comes out
    /// of it.
    pub(super) const fn memory(&self) -> u64 {
        self.end - self.start + self.decoded_len
    }
}

impl<T> Record<T> {
    fn new(blob: Stored<T>) -> Self {
        Self {
            entry: blob.entry,
            needed_for: vec![blob.needed_for],
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
