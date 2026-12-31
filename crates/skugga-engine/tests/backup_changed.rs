//! Images that change while they are backed up (image-backup FR-08).

#[path = "support/backup_content.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_content;
#[path = "support/backup_run.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod backup_run;
#[path = "../../skugga-format/tests/support/gpt_builder.rs"]
mod gpt_builder;
#[path = "support/images.rs"]
#[allow(dead_code, reason = "shared with other tests")]
mod images;

use skugga_engine::source::Provenance;
use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime};

use backup_run::{new_repository, run};
use images::{Image, noise};
use skugga_engine::Error;
use skugga_engine::image::ImageFile;
use skugga_engine::source::BlockSource;
use tempfile::TempDir;

const CHUNK: usize = 64 << 10;
/// Chunks that are read at once.
const REQUEST: usize = 16;
const CHUNKS: usize = 4 * REQUEST;

type Change = fn(&mut File) -> io::Result<()>;

/// An image file that something else changes right after the content at a position was read. Until
/// then, the content is read in order, whatever thread asks for it.
struct ChangedAfter<'a> {
    image: ImageFile,
    path: &'a Path,
    position: u64,
    change: Mutex<Option<Change>>,
    is_changed: AtomicBool,
    /// Where the content that was not read yet starts.
    next: AtomicU64,
}

impl ChangedAfter<'_> {
    fn is_changed(&self) -> bool {
        self.is_changed.load(Ordering::SeqCst)
    }
}

impl BlockSource for ChangedAfter<'_> {
    fn size(&self) -> u64 {
        self.image.size()
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        // Not a read of the tables or of metadata.
        let is_content = buf.len() >= CHUNK;
        while is_content && offset > self.next.load(Ordering::SeqCst) && !self.is_changed() {
            thread::sleep(Duration::from_millis(1));
        }
        self.image.read_at(offset, buf)?;
        if is_content
            && offset == self.position
            && let Some(change) = self.change.lock().unwrap().take()
        {
            change(&mut File::options().write(true).open(self.path)?)?;
            self.is_changed.store(true, Ordering::SeqCst);
        }
        if is_content {
            let end = offset + buf.len() as u64;
            self.next.fetch_max(end, Ordering::SeqCst);
        }
        Ok(())
    }

    fn check_unchanged(&self) -> io::Result<()> {
        self.image.check_unchanged()
    }

    fn provenance(&self) -> Provenance {
        self.image.provenance()
    }

    fn expect_outside(&self, repository: &Path) -> Result<(), Error> {
        self.image.expect_outside(repository)
    }
}

/// Writes an image whose modification time is long ago, so that every write changes it.
fn write_image(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    let file = File::options().write(true).open(path).unwrap();
    let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    file.set_modified(long_ago).unwrap();
}

fn overwrite(file: &mut File) -> io::Result<()> {
    file.seek(SeekFrom::Start(CHUNK as u64))?;
    file.write_all(&[1; 512])
}

fn truncate(file: &mut File) -> io::Result<()> {
    file.set_len(CHUNK as u64)
}

fn grow(file: &mut File) -> io::Result<()> {
    file.seek(SeekFrom::End(0))?;
    file.write_all(&[1; 512])
}

#[test]
fn changed_source_creates_no_backup() {
    let image = Image::new(&[noise(1, CHUNKS * CHUNK)]);
    let chunk = |index: usize| (image.partitions[0].start + index * CHUNK) as u64;
    // The change, the start of the request after which it happens, and the offset of the error.
    let last = CHUNKS - REQUEST;
    let cases: [(&str, Change, usize, u64); 5] = [
        ("written to", overwrite, REQUEST, 0),
        ("written to after the last read", overwrite, last, 0),
        ("truncated", truncate, REQUEST, chunk(2 * REQUEST)),
        ("truncated after the last read", truncate, last, 0),
        ("grown", grow, REQUEST, 0),
    ];

    let directory = TempDir::new().unwrap();
    let path = directory.path().join("disk.img");
    let (_directory, repository) = new_repository(CHUNK);
    write_image(&path, &Image::new(&[noise(2, CHUNK)]).bytes);
    let earlier = run(&ImageFile::open(&path).unwrap(), &repository).unwrap();

    for (case, change, after, expected_offset) in cases {
        write_image(&path, &image.bytes);
        let source = ChangedAfter {
            image: ImageFile::open(&path).unwrap(),
            path: &path,
            position: chunk(after),
            change: Mutex::new(Some(change)),
            is_changed: AtomicBool::new(false),
            next: AtomicU64::new(chunk(0)),
        };

        let result = run(&source, &repository);

        assert!(source.is_changed(), "{case}: not changed");
        let Err(Error::Source { offset, source }) = result else {
            panic!("{case}: {result:?}");
        };
        assert_eq!(offset, expected_offset, "{case}");
        assert!(source.to_string().contains("unmount"), "{case}: {source}");
        let list = repository.backups().unwrap();
        assert!(list.damaged.is_empty(), "{case}: {:?}", list.damaged);
        let ids: Vec<_> = list.valid.iter().map(|backup| backup.id).collect();
        assert_eq!(ids, [earlier.backup_id], "{case}");
    }
}
