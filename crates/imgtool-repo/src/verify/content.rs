//! Checking packs and reading the blobs in them.

use std::collections::{HashMap, HashSet};

use imgtool_format::blob::BlobType;
use imgtool_format::header::ObjectId;
use imgtool_format::index::IndexedPack;
use imgtool_format::pack::PackEntry;

use super::{EntryKey, Error, Extent, ObjectName, Verifier, blame_file, expect_pack, files};
use crate::mem_index::BlobLocation;
use crate::reader::read_record;
use crate::rebuild::read_pack;
use crate::storage::ReadFile;

/// The directory of a pack, or `None` if it cannot be used.
type Directory = Option<(ObjectId, Option<IndexedPack>)>;

/// The pack that was read last, so that it need not be opened for each of its blobs.
type OpenPack = Option<(ObjectId, Box<dyn ReadFile>)>;

impl Verifier<'_> {
    /// Checks that all indexed packs exist with the right length. The copies in others are bad.
    pub(super) fn check_packs(&mut self, existing: &HashMap<ObjectId, u64>) -> Result<(), Error> {
        // Packs that links lead to can be read, but are not listed.
        let is_listed = |(pack, len): &(_, _)| existing.get(pack).copied() == *len;
        let in_doubt: Vec<_> = self.index.packs().filter(|p| !is_listed(p)).collect();
        let mut unusable = HashSet::new();
        for (pack, len) in in_doubt {
            self.cancel.check()?;
            unusable.extend(self.unusable_pack(pack, len)?);
        }
        if unusable.is_empty() {
            return Ok(());
        }
        let is_bad = |key: &EntryKey| {
            let BlobLocation { pack, pack_len, .. } = self.index.location(*key);
            unusable.contains(&(pack, pack_len))
        };
        for key in self.index.keys().filter(is_bad) {
            self.bad.insert(key);
        }
        Ok(())
    }

    /// Reads the header, directory and footer of each indexed pack, which `rebuild-index` needs,
    /// and compares them with what the index lists. The entries of a pack follow each other in the
    /// index, so each is read once, or once for each index file that lists it.
    pub(super) fn check_directories(&mut self) -> Result<(), Error> {
        let mut last = None;
        for key in self.index.keys() {
            self.check_listing(key, &mut last)?;
        }
        Ok(())
    }

    /// `last` is the directory that was read last.
    fn check_listing(&mut self, key: EntryKey, last: &mut Directory) -> Result<(), Error> {
        if self.bad.contains(key) {
            return Ok(());
        }
        let copy = self.index.location(key);
        if last.as_ref().is_none_or(|(pack, _)| *pack != copy.pack) {
            self.cancel.check()?;
            *last = Some((copy.pack, self.directory_of(copy.pack)?));
        }
        let content = last.as_ref().and_then(|(_, content)| content.as_ref());
        if content.is_some_and(|content| !lists(content, &copy.entry)) {
            self.report_metadata(copy.pack, disagrees(copy.pack));
        }
        Ok(())
    }

    /// Returns `None` for a pack whose directory cannot be used, which is reported.
    fn directory_of(&mut self, pack: ObjectId) -> Result<Option<IndexedPack>, Error> {
        match read_pack(self.repository, pack) {
            Ok(content) => Ok(Some(content)),
            Err(error) => {
                let error = blame_file(self.repository, error)?;
                self.report_metadata(pack, error);
                Ok(None)
            }
        }
    }

    /// Damage although every blob may be intact: without it, the index cannot be rebuilt.
    fn report_metadata(&mut self, pack: ObjectId, error: Error) {
        // One of another repository or a newer version is not ours to retire.
        if matches!(error, Error::Corrupt { .. } | Error::Storage { .. }) {
            self.bad_metadata.push(pack);
        }
        let finding = self.findings.add_file(ObjectName::Pack(pack), error);
        self.findings.list[finding].is_damage = true;
    }

    /// Reports a pack that is gone or has another length, and returns it.
    fn unusable_pack(
        &mut self,
        pack: ObjectId,
        len: Option<u64>,
    ) -> Result<Option<(ObjectId, Option<u64>)>, Error> {
        let Err(error) = expect_pack(self.repository, pack, len) else {
            return Ok(None);
        };
        let error = blame_file(self.repository, error)?;
        // An interrupted sweep leaves an index that still lists the packs it deleted.
        let is_gone = matches!(error, Error::Missing { .. });
        let finding = self.findings.add_file(ObjectName::Pack(pack), error);
        self.findings.list[finding].is_damage |= !is_gone;
        Ok(Some((pack, len)))
    }

    /// Reads the copies that were not read when the references to maps were followed, with each
    /// pack opened once.
    pub(super) fn read_blobs(&mut self, extent: Extent) -> Result<(), Error> {
        if extent == Extent::Maps {
            return Ok(());
        }
        let mut open = None;
        for key in self.index.keys() {
            self.read_unread_copy(key, extent, &mut open)?;
        }
        Ok(())
    }

    fn read_unread_copy(
        &mut self,
        key: EntryKey,
        extent: Extent,
        open: &mut OpenPack,
    ) -> Result<(), Error> {
        let copy = self.index.location(key);
        let is_wanted = match (copy.entry.info.blob_type, self.referenced.contains(key)) {
            (BlobType::Data, true) => true,
            (BlobType::Map, true) => false,
            (_, false) => extent == Extent::EveryCopy,
        };
        if !is_wanted || self.bad.contains(key) {
            return Ok(());
        }
        self.cancel.check()?;
        self.count(&copy);
        match self.read_copy(&copy, open) {
            Ok(_) => Ok(()),
            Err(error) => self.mark_bad(key, error),
        }
    }

    fn read_copy(&self, copy: &BlobLocation, open: &mut OpenPack) -> Result<Vec<u8>, Error> {
        let mut file = match open.take() {
            Some((pack, file)) if pack == copy.pack => file,
            _ => files::open_file(self.repository.storage(), &ObjectName::Pack(copy.pack))?,
        };
        let raw = read_record(self.repository, file.as_mut(), copy);
        *open = Some((copy.pack, file));
        raw
    }

    /// Reads the copies of a map that were not read before, and returns the content of a good copy
    /// if there is any. Only for that, one may be read again.
    pub(super) fn read_map(&mut self, copies: &[EntryKey]) -> Result<Option<Vec<u8>>, Error> {
        let mut content = None;
        for &key in copies {
            let is_new = self.referenced.insert(key);
            let is_needed = (is_new || content.is_none()) && !self.bad.contains(key);
            let raw = is_needed.then(|| self.read_map_copy(key, is_new));
            content = content.or(raw.transpose()?.flatten());
        }
        Ok(content)
    }

    fn read_map_copy(&mut self, key: EntryKey, is_new: bool) -> Result<Option<Vec<u8>>, Error> {
        let copy = self.index.location(key);
        if is_new {
            self.count(&copy);
        }
        match self.read_copy(&copy, &mut None) {
            Ok(raw) => Ok(Some(raw)),
            Err(error) => self.mark_bad(key, error).map(|()| None),
        }
    }

    fn count(&mut self, copy: &BlobLocation) {
        self.blobs_read += 1;
        self.bytes_read += copy.entry.info.record_len();
    }

    fn mark_bad(&mut self, key: EntryKey, error: Error) -> Result<(), Error> {
        let error = blame_file(self.repository, error)?;
        let pack = self.index.location(key).pack;
        self.findings.add_file(ObjectName::Pack(pack), error);
        self.bad.insert(key);
        self.is_affected = true;
        Ok(())
    }
}

fn lists(content: &IndexedPack, entry: &PackEntry) -> bool {
    let entries = content.entries();
    let found = entries.binary_search_by_key(&entry.offset, |it| it.offset);
    found.is_ok_and(|at| entries[at] == *entry)
}

fn disagrees(pack: ObjectId) -> Error {
    Error::Corrupt {
        object: ObjectName::Pack(pack),
        detail: "the index does not match the pack",
    }
}
