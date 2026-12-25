//! Names that a crash can undo, because no directory was flushed after they changed.

use std::fs;
use std::io;
use std::time::SystemTime;

use imgtool_format::header::ObjectId;
use imgtool_repo::storage::ObjectName;

use super::{Faults, NameLoss, Written};

/// A change of a name that is not durable.
#[derive(Debug)]
pub(super) enum Change {
    Published {
        tmp: ObjectId,
        name: ObjectName,
    },
    Removed {
        name: ObjectName,
        content: Vec<u8>,
        modified: SystemTime,
        written: Option<Written>,
    },
}

impl Change {
    const fn name(&self) -> &ObjectName {
        match self {
            Self::Published { name, .. } | Self::Removed { name, .. } => name,
        }
    }
}

fn directory(name: &ObjectName) -> String {
    let path = name.to_string();
    let (directory, _) = path.rsplit_once('/').unwrap_or_default();
    directory.to_owned()
}

impl Faults {
    /// Calls `remove` for a file and keeps what is needed to undo that.
    pub(super) fn removing(
        &self,
        name: ObjectName,
        remove: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        let path = self.root.join(name.to_string());
        let content = fs::read(&path)?;
        let modified = fs::metadata(&path)?.modified()?;
        remove()?;
        let mut state = self.state();
        let written = state.files.remove(&name);
        state.changes.push(Change::Removed {
            name,
            content,
            modified,
            written,
        });
        Ok(())
    }

    /// Undoes changes of names that were not made durable, the last one first, and returns how
    /// many. What was published is under `tmp/` again. To lose unflushed bytes too, call
    /// [`Faults::lose_unflushed`] afterwards.
    pub fn lose_names(&self, loss: NameLoss) -> usize {
        let changes = std::mem::take(&mut self.state().changes);
        let is_lost =
            |change: &Change| loss == NameLoss::All || matches!(change, Change::Published { .. });
        let lost = changes.into_iter().rev().filter(is_lost);
        lost.map(|change| self.undo(change)).count()
    }

    /// Makes everything durable, as a system does by itself after some time.
    pub fn settle(&self) {
        let mut state = self.state();
        state.changes.clear();
        let files = state.files.values_mut();
        files.for_each(|file| file.flushed = file.len);
    }

    fn undo(&self, change: Change) {
        let path = |name: ObjectName| self.root.join(name.to_string());
        let files = &mut self.state().files;
        match change {
            // The file is gone if it was removed and only publications are undone.
            Change::Published { name, .. } if !path(name).exists() => {}
            Change::Published { tmp, name } => {
                let tmp = ObjectName::Tmp(tmp);
                fs::rename(path(name), path(tmp)).unwrap();
                files.remove(&name).map(|file| files.insert(tmp, file));
            }
            Change::Removed {
                name,
                content,
                modified,
                written,
            } => {
                fs::write(path(name), content).unwrap();
                let file = fs::File::options().write(true).open(path(name)).unwrap();
                file.set_modified(modified).unwrap();
                written.map(|written| files.insert(name, written));
            }
        }
    }

    /// A flush of a directory makes all changes in it durable.
    pub(super) fn synced_directories_of(&self, names: &[ObjectName]) {
        let flushed: Vec<_> = names.iter().map(directory).collect();
        let mut state = self.state();
        let is_pending = |change: &Change| !flushed.contains(&directory(change.name()));
        state.changes.retain(is_pending);
    }

    /// The flush of a published file makes only its own name durable.
    pub(super) fn synced_name(&self, synced: &ObjectName) {
        if self.state().needs_directory_flush {
            return;
        }
        let is_pending =
            |change: &Change| !matches!(change, Change::Published { name, .. } if name == synced);
        self.state().changes.retain(is_pending);
    }
}
