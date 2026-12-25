//! What a verification reports.

use std::collections::HashMap;
use std::fmt;

use imgtool_format::blob::BlobId;
use imgtool_format::header::ObjectId;

use crate::error::Error;
use crate::reader::{DamagedIndex, missing_blob};
use crate::storage::ObjectName;

/// Something that is damaged, missing or cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DamagedObject {
    File(ObjectName),
    /// Blobs that no index file lists. They are one finding, because a lost index file can have
    /// listed millions.
    UnlistedBlobs {
        first: BlobId,
        /// How often the maps refer to such blobs.
        references: u64,
    },
}

impl fmt::Display for DamagedObject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(name) => name.fmt(f),
            Self::UnlistedBlobs { references, .. } => {
                write!(f, "blobs that no index lists ({references} references)")
            }
        }
    }
}

/// One finding of a verification.
#[derive(Debug)]
pub struct Finding {
    pub object: DamagedObject,
    /// The first problem found, but [`Error::Corrupt`] rather than a failure to read.
    pub error: Error,
    /// Backups that are incomplete because of this, in ascending order of their ids.
    pub backups: Vec<ObjectId>,
    /// `false` for a pack that is gone or has bad blobs, if every blob in it that a verified
    /// backup needs has an intact copy elsewhere.
    pub is_damage: bool,
}

impl Finding {
    /// Replaces a failure to read, after which the file may well be intact.
    fn prefer_damage(&mut self, error: Error) {
        if !matches!(self.error, Error::Corrupt { .. }) && matches!(error, Error::Corrupt { .. }) {
            self.error = error;
        }
    }
}

/// Collects findings, one for each object.
#[derive(Debug, Default)]
pub(super) struct Findings {
    pub(super) list: Vec<Finding>,
    files: HashMap<ObjectName, usize>,
    unlisted_blobs: Option<usize>,
    /// Index files that may have listed what is missing.
    indexes: Vec<usize>,
}

impl Findings {
    pub(super) fn new(damaged: Vec<DamagedIndex>) -> Self {
        let mut findings = Self::default();
        for index in damaged {
            let position = findings.add_file(index.file, index.error);
            findings.indexes.push(position);
        }
        findings
    }

    /// Returns the position of the finding for this file.
    pub(super) fn add_file(&mut self, file: ObjectName, error: Error) -> usize {
        if let Some(&position) = self.files.get(&file) {
            self.list[position].prefer_damage(error);
            return position;
        }
        self.files.insert(file, self.list.len());
        self.push(Finding {
            object: DamagedObject::File(file),
            error,
            backups: Vec::new(),
            is_damage: !matches!(file, ObjectName::Pack(_)),
        })
    }

    pub(super) fn file(&self, file: ObjectName) -> Option<usize> {
        self.files.get(&file).copied()
    }

    /// Returns the findings that explain why no index lists a blob.
    pub(super) fn add_unlisted(&mut self, id: &BlobId) -> Vec<usize> {
        if !self.indexes.is_empty() {
            return self.indexes.clone();
        }
        let position = self.unlisted_blobs.unwrap_or_else(|| {
            self.push(Finding {
                object: DamagedObject::UnlistedBlobs {
                    first: *id,
                    references: 0,
                },
                error: missing_blob(id),
                backups: Vec::new(),
                is_damage: true,
            })
        });
        self.unlisted_blobs = Some(position);
        if let DamagedObject::UnlistedBlobs { references, .. } = &mut self.list[position].object {
            *references += 1;
        }
        vec![position]
    }

    /// Records that a backup is incomplete because of a finding.
    pub(super) fn affect(&mut self, finding: usize, backup: ObjectId) {
        let finding = &mut self.list[finding];
        finding.is_damage = true;
        if finding.backups.last() != Some(&backup) {
            finding.backups.push(backup);
        }
    }

    pub(super) fn into_sorted(mut self) -> Vec<Finding> {
        self.list.sort_by_key(|finding| finding.object);
        self.list
    }

    fn push(&mut self, finding: Finding) -> usize {
        self.list.push(finding);
        self.list.len() - 1
    }
}
