//! Facts about the entries of an index, at one bit each.

use super::{EntryKey, MemIndex};

const WORD_BITS: u32 = u64::BITS;

/// A set of the entries of one index. A set of blob ids would take 32 bytes for each.
#[derive(Debug)]
pub(crate) struct EntrySet {
    words: Vec<u64>,
}

impl EntrySet {
    /// An empty set for the entries that the index has now.
    pub(crate) fn new(index: &MemIndex) -> Self {
        Self {
            words: vec![0; index.len.div_ceil(WORD_BITS as usize)],
        }
    }

    /// Returns whether the entry was not in the set before. It may have been added to the index
    /// after the set was created.
    pub(crate) fn insert(&mut self, key: EntryKey) -> bool {
        let is_new = !self.contains(key);
        let word = (key.0 / WORD_BITS) as usize;
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
        self.words[word] |= 1 << (key.0 % WORD_BITS);
        is_new
    }

    pub(crate) fn remove(&mut self, key: EntryKey) {
        if let Some(word) = self.words.get_mut((key.0 / WORD_BITS) as usize) {
            *word &= !(1 << (key.0 % WORD_BITS));
        }
    }

    pub(crate) fn contains(&self, key: EntryKey) -> bool {
        let word = self.words.get((key.0 / WORD_BITS) as usize);
        word.is_some_and(|word| word & 1 << (key.0 % WORD_BITS) != 0)
    }
}
