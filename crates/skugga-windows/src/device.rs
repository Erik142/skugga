//! The only place that opens the disks, volumes and snapshots of a backup. None is opened for
//! writing, and everything that is opened is written down.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::pool::{Lent, Pool};

/// Enough for the readers of a backup. Windows works through the requests on one handle one after
/// the other.
const HANDLES: usize = 4;

/// Opens devices, and remembers them. Clones share the record.
#[derive(Clone, Default)]
pub struct Devices {
    record: Arc<Mutex<Vec<Entry>>>,
}

struct Entry {
    path: String,
    access: u32,
    most_lent: Arc<AtomicUsize>,
}

/// A device that was opened, or that Windows refused to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub path: String,
    /// The `ACCESS_MASK` that Windows was asked for: 0 or `FILE_READ_DATA`, which is 1.
    pub access: u32,
    /// The most calls that were in progress at once, each on a handle of its own.
    pub most_at_once: usize,
}

impl Devices {
    /// Everything so far, in the order in which it was opened.
    pub fn opened(&self) -> Vec<Opened> {
        let opened = |entry: &Entry| Opened {
            path: entry.path.clone(),
            access: entry.access,
            most_at_once: entry.most_lent.load(Ordering::Relaxed),
        };
        self.lock().iter().map(opened).collect()
    }

    /// Opens a whole disk for reading.
    pub(crate) fn disk(&self, number: u32) -> io::Result<Device> {
        self.for_reading(&format!(r"\\.\PhysicalDrive{number}"), |_| Ok(()))
    }

    /// Opens the snapshot of an NTFS volume for reading, up to the end of its partition.
    pub(crate) fn snapshot(&self, path: &str) -> io::Result<Device> {
        // Windows keeps this for each handle.
        self.for_reading(path, skugga_os::allow_reads_after_the_clusters)
    }

    /// Opens a volume without any access, which is enough to ask where it is.
    pub(crate) fn volume_without_access(&self, path: &str) -> io::Result<File> {
        self.remember(path, 0);
        OpenOptions::new().access_mode(0).open(path)
    }

    /// `prepare` runs on each handle before it is in the pool, so that it does not count as a call
    /// in progress.
    fn for_reading(
        &self,
        path: &str,
        prepare: impl Fn(&File) -> io::Result<()>,
    ) -> io::Result<Device> {
        const FILE_READ_DATA: u32 = 1;
        let most_lent = self.remember(path, FILE_READ_DATA);
        let open = |_| {
            let handle = OpenOptions::new().access_mode(FILE_READ_DATA).open(path)?;
            prepare(&handle)?;
            Ok(handle)
        };
        let handles = (0..HANDLES).map(open).collect::<io::Result<_>>()?;
        Ok(Device {
            handles: Pool::new(handles, most_lent),
        })
    }

    fn remember(&self, path: &str, access: u32) -> Arc<AtomicUsize> {
        let most_lent = Arc::default();
        self.lock().push(Entry {
            path: path.to_owned(),
            access,
            most_lent: Arc::clone(&most_lent),
        });
        most_lent
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        let record = self.record.lock();
        record.expect("no thread panics while it holds the lock")
    }
}

/// A disk or snapshot that is open for reading.
pub(crate) struct Device {
    handles: Pool<File>,
}

impl Device {
    /// A handle for one question or read. Waits if all are in use.
    pub(crate) fn handle(&self) -> Lent<'_, File> {
        self.handles.lend()
    }

    /// Fills `buf`. Windows refuses what is not aligned to the sectors.
    pub(crate) fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        read_exact_at(&self.handle(), offset, buf)
    }
}

fn read_exact_at(file: &File, mut offset: u64, mut buf: &mut [u8]) -> io::Result<()> {
    while !buf.is_empty() {
        // The position comes with the request. That of the handle is not used.
        let len = file.seek_read(buf, offset)?;
        if len == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[len..];
        offset += len as u64;
    }
    Ok(())
}
