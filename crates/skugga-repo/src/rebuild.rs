//! Rebuilding the index from pack files.
//!
//! Only new index files are written. Every readable pack is listed again, and damaged index
//! files are superseded. Healthy ones stay in force: one may list a pack that cannot be read
//! completely now, whose intact blobs would otherwise be lost.

mod index_writer;

use skugga_format::header::{FileHeader, FileKind, HEADER_LEN, ObjectId};
use skugga_format::index::IndexedPack;
use skugga_format::pack::{FOOTER_LEN, PackOutline};

use crate::cancel::CancelToken;
use crate::error::{Error, StorageOp};
use crate::reader::{DamagedIndex, blame_file, read_at, read_index};
use crate::repository::{Repository, files};
use crate::storage::{ObjectKind, ObjectName};

pub(crate) use index_writer::IndexWriter;

/// What a rebuild did.
#[derive(Debug, Default)]
pub struct RebuildReport {
    /// Packs listed in the new index files.
    pub indexed_packs: u64,
    pub unreadable_packs: Vec<UnreadablePack>,
    /// Damaged index files that readers ignore from now on.
    pub superseded_indexes: Vec<ObjectName>,
    /// Index files that could not be read or belong to another repository. They stay in force,
    /// because they may be intact.
    pub unreadable_indexes: Vec<DamagedIndex>,
}

/// A pack that a rebuild had to leave out.
#[derive(Debug)]
pub struct UnreadablePack {
    pub file: ObjectName,
    pub error: Error,
}

impl Repository {
    /// Writes new index files from the directories of the pack files, without modifying any
    /// published file. Records are not read, so a damaged blob is only noticed when it is used.
    ///
    /// Holds the writer lock, so it fails like [`start_session`](Self::start_session) does. A
    /// pack that cannot be read is reported and left out. If cancelled, no damaged index has
    /// been superseded. An index that a newer version wrote is refused with
    /// [`Error::Unsupported`].
    pub fn rebuild_index(&self, cancel: &CancelToken) -> Result<RebuildReport, Error> {
        rebuild(self, cancel, IndexWriter::new)
    }
}

/// `start` gets the index files to supersede.
fn rebuild<'r>(
    repository: &'r Repository,
    cancel: &CancelToken,
    start: impl FnOnce(&'r Repository, Vec<ObjectId>) -> IndexWriter<'r>,
) -> Result<RebuildReport, Error> {
    let _lock = repository.lock_for_writing()?;
    let mut report = RebuildReport::default();
    let damaged = damaged_indexes(repository, cancel, &mut report)?;
    let mut writer = start(repository, damaged);
    for (id, _) in files::list_files(repository.storage(), ObjectKind::Pack)? {
        cancel.check()?;
        match read_pack(repository, id) {
            Ok(pack) => {
                writer.add(pack)?;
                report.indexed_packs += 1;
            }
            Err(error) => {
                // Every pack seems unreadable once the repository has disappeared.
                let error = blame_file(repository, error)?;
                let file = ObjectName::Pack(id);
                report.unreadable_packs.push(UnreadablePack { file, error });
            }
        }
    }
    for file in files::list_irregular(repository.storage(), ObjectKind::Pack)? {
        let error = files::not_regular();
        report.unreadable_packs.push(UnreadablePack { file, error });
    }
    cancel.check()?;
    writer.finish()?;
    Ok(report)
}

/// Adds all unusable index files to the report and returns those to supersede.
fn damaged_indexes(
    repository: &Repository,
    cancel: &CancelToken,
    report: &mut RebuildReport,
) -> Result<Vec<ObjectId>, Error> {
    let mut damaged = Vec::new();
    for (id, _) in files::list_files(repository.storage(), ObjectKind::Index)? {
        cancel.check()?;
        let file = ObjectName::Index(id);
        match read_index(repository, id)? {
            Ok(_) => {}
            Err(Error::Corrupt { .. }) => {
                damaged.push(id);
                report.superseded_indexes.push(file);
            }
            Err(error) => report.unreadable_indexes.push(DamagedIndex { file, error }),
        }
    }
    let linked = files::list_irregular(repository.storage(), ObjectKind::Index)?;
    report
        .unreadable_indexes
        .extend(linked.into_iter().map(|file| DamagedIndex {
            file,
            error: files::not_regular(),
        }));
    Ok(damaged)
}

/// Reads and verifies the header, directory and footer of a pack.
pub(crate) fn read_pack(repository: &Repository, id: ObjectId) -> Result<IndexedPack, Error> {
    let name = ObjectName::Pack(id);
    let invalid = |error| Error::format(name, error);
    let chunk_size = repository.config().chunk_size();
    let mut file = files::open_file(repository.storage(), &name)?;
    let len = file
        .size()
        .map_err(|source| Error::storage(StorageOp::Len, source))?;
    let footer_offset = len.checked_sub(FOOTER_LEN as u64).ok_or(Error::Corrupt {
        object: name,
        detail: "pack is too short",
    })?;

    let mut header = [0; HEADER_LEN];
    read_at(file.as_mut(), name, 0, &mut header)?;
    let mut footer = [0; FOOTER_LEN];
    read_at(file.as_mut(), name, footer_offset, &mut footer)?;
    let outline = PackOutline::parse(&header, &footer, len).map_err(invalid)?;
    let range = outline.directory_range();
    // The outline limits the directory to the entries of 2^20 blobs.
    let mut directory = vec![0; (range.end - range.start) as usize];
    read_at(file.as_mut(), name, range.start, &mut directory)?;
    // Judged before the entries, which another chunk size makes invalid: a damaged pack counts as
    // empty.
    let owner = FileHeader::parse(&header, FileKind::Pack).map(|it| it.repository_id);
    if owner.is_ok_and(|owner| owner != repository.id()) && outline.is_intact(&directory) {
        return Err(Error::Foreign { object: name });
    }
    let entries = outline.entries(&directory, chunk_size).map_err(invalid)?;
    let ids = outline.header().expect_ids(repository.id(), id);
    ids.map_err(invalid)?;
    IndexedPack::new(id, entries, chunk_size).map_err(invalid)
}

#[cfg(test)]
mod tests;
