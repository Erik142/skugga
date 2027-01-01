//! A backup of a disk that is slowed down, cancelled or fails at a given moment.

use std::io;
use std::mem;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use skugga_engine::Error;
use skugga_engine::backup::Control;
use skugga_engine::disk::{DiskBackup, DiskBackupOptions, SystemClock, Volume};
use skugga_engine::progress::Progress;
use skugga_engine::report::Report;
use skugga_repo::Repository;
use skugga_repo::cancel::CancelToken;
use skugga_repo::storage::{ObjectName, Storage};
use skugga_windows::{Devices, WindowsDisk};

use super::fault_storage::{Faults, Op};
use super::run::watched;
use super::seam::{LIMIT, Watcher};

/// Of the repositories. No read of content is smaller.
pub const CHUNK: usize = 64 << 10;
/// How many threads read content at once.
pub const READERS: usize = 4;

/// What happens while the content of the snapshot is read.
pub enum Act {
    None,
    /// Every read takes this much longer.
    Delay(Duration),
    /// In the read that exceeds this number of bytes.
    CancelAfter(usize),
    /// When everything was stored, but before the commit.
    CancelAtTheEnd,
    /// A chunk cannot be read, of a request that starts when this many packs are in the repository.
    FailAfterPacks(usize, Faults),
}

pub struct Attempt {
    pub disk: u32,
    /// Numbers of partitions.
    pub exclude: Vec<u32>,
    pub storage: Box<dyn Storage>,
    pub workers: usize,
    pub act: Act,
}

pub struct Outcome {
    pub result: Result<Report, Error>,
    /// Since the snapshot was there.
    duration: Duration,
    probe: Arc<Probe>,
}

enum Event {
    Created(Instant),
    Ended(Result<Report, Error>),
}

/// Sees every read of the snapshot.
struct Probe {
    act: Act,
    cancel: CancelToken,
    events: Sender<Event>,
    /// Of content.
    bytes_read: AtomicUsize,
    /// Reads of content that started after the cancel.
    late: AtomicUsize,
    /// The place of the volume on the disk.
    start: OnceLock<u64>,
    /// A position in the volume that cannot be read.
    bad: OnceLock<u64>,
}

impl Watcher for Probe {
    fn created(&self, volume: &Volume) {
        self.start.set(volume.offset).unwrap();
        self.events.send(Event::Created(Instant::now())).unwrap();
    }

    fn before_read(&self, offset: u64, len: usize) -> io::Result<()> {
        if len < CHUNK {
            return Ok(());
        }
        if self.cancel.is_cancelled() {
            self.late.fetch_add(1, Ordering::SeqCst);
        }
        let end = self.bytes_read.fetch_add(len, Ordering::SeqCst) + len;
        match &self.act {
            Act::Delay(time) => thread::sleep(*time),
            Act::CancelAfter(bytes) if end > *bytes => self.cancel.cancel(),
            Act::FailAfterPacks(packs, faults) if published_packs(faults) >= *packs => {
                return self.fail_in(offset, len);
            }
            _ => {}
        }
        Ok(())
    }
}

pub fn published_packs(faults: &Faults) -> usize {
    let log = faults.log();
    let is_pack = |op: &&Op| matches!(op, Op::Publish(_, ObjectName::Pack(_)));
    log.iter().filter(is_pack).count()
}

impl Probe {
    fn reported(&self, progress: Progress) {
        if matches!(self.act, Act::CancelAtTheEnd) && progress.done == progress.total {
            self.cancel.cancel();
        }
    }

    /// The first request of several chunks decides where the bad sector is. The chunks of a request
    /// that failed are read again one by one.
    fn fail_in(&self, offset: u64, len: usize) -> io::Result<()> {
        let end = offset + len as u64;
        if len > CHUNK {
            let _ = self.bad.set(end - CHUNK as u64 + 1000);
        }
        match self.bad.get() {
            Some(bad) if (offset..end).contains(bad) => Err(io::Error::other("bad sector")),
            _ => Ok(()),
        }
    }
}

impl Attempt {
    /// Runs the backup and gives up the repository, which no thread can use any more then.
    /// `on_progress` is called for every event.
    pub fn run(mut self, on_progress: impl Fn(&Repository, Progress) + Send + 'static) -> Outcome {
        let (events, received) = mpsc::channel();
        let probe = Arc::new(Probe {
            act: mem::replace(&mut self.act, Act::None),
            cancel: CancelToken::default(),
            events: events.clone(),
            bytes_read: AtomicUsize::new(0),
            late: AtomicUsize::new(0),
            start: OnceLock::new(),
            bad: OnceLock::new(),
        });
        let watcher = Arc::clone(&probe);
        thread::spawn(move || {
            let result = self.back_up(&watcher, on_progress);
            events.send(Event::Ended(result)).unwrap();
        });

        let mut created = None;
        let result = loop {
            match received
                .recv_timeout(LIMIT)
                .expect("the backup does not end")
            {
                Event::Created(moment) => created = Some(moment),
                Event::Ended(result) => break result,
            }
        };
        let duration = created.map_or(Duration::ZERO, |it| it.elapsed());
        println!("{result:?}, {duration:?} after the snapshot");
        Outcome {
            result,
            duration,
            probe,
        }
    }

    fn back_up(
        self,
        probe: &Arc<Probe>,
        on_progress: impl Fn(&Repository, Progress),
    ) -> Result<Report, Error> {
        let repository = Repository::open_in(self.storage).unwrap();
        let devices = Devices::default();
        let progress = |progress: Progress| {
            probe.reported(progress);
            on_progress(&repository, progress);
        };
        let backup = DiskBackup {
            disk: &WindowsDisk::open(&devices, self.disk)?,
            snapshots: &watched(&devices, probe.clone()),
            repository: &repository,
            options: &DiskBackupOptions {
                exclude: self.exclude,
                ..DiskBackupOptions::default()
            },
            control: &Control {
                progress: &progress,
                cancel: &probe.cancel,
            },
            notice: &|notice| println!("{notice:?}"),
            clock: &SystemClock,
        };
        backup.run(NonZeroUsize::new(self.workers).unwrap())
    }
}

impl Outcome {
    /// Fails if the end came later than 10 s after the snapshot, which was before the fault.
    pub fn expect_in_time(&self, case: &str) {
        let limit = Duration::from_secs(10);
        assert!(self.duration < limit, "{case}: {:?}", self.duration);
    }

    /// How much content was read.
    pub fn bytes_read(&self) -> usize {
        self.probe.bytes_read.load(Ordering::SeqCst)
    }

    /// Reads of content that started after the cancel.
    pub fn late_reads(&self) -> usize {
        self.probe.late.load(Ordering::SeqCst)
    }

    /// Where the chunk starts that could not be read, as a position on the disk.
    pub fn bad_chunk(&self) -> Option<u64> {
        let bad = self.probe.bad.get()?;
        Some(self.probe.start.get()? + bad - bad % CHUNK as u64)
    }
}
