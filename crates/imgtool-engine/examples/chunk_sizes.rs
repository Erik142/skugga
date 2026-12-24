//! Chunk size measurement (image-backup FR-20, NFR-03; the figures are in `docs/format.md`
//! section 2).
//!
//! Writes a synthetic disk image of 4 GiB, backs it up into one repository per chunk size,
//! changes 1 % of its 4 KiB blocks and backs it up again. Needs about 12 GiB of temporary disk
//! (`TMPDIR`), all of which it removes. Run with `--release`.

#[path = "../../imgtool-format/tests/support/gpt_builder.rs"]
mod gpt_builder;

use std::collections::HashSet;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::num::NonZeroUsize;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use gpt_builder::{Entry, GptImage, name};
use imgtool_engine::backup::{BackupOptions, Control, backup};
use imgtool_engine::image::ImageFile;
use imgtool_engine::progress::Progress;
use imgtool_repo::cancel::CancelToken;
use imgtool_repo::{CreateOptions, Repository};
use tempfile::TempDir;

const SECTOR: u64 = 512;
const BLOCK: usize = 4 << 10;
const PARTITION_START: u64 = 1 << 20;
const PARTITION_BLOCKS: u64 = (4 << 30) / BLOCK as u64;
/// Content comes in pieces of 4 KiB to just under 4 MiB. Each of the ten ranges from a power of two to the
/// next is as likely.
const PIECE_DOUBLINGS: u64 = 10;
const CHUNK_SIZES: [u32; 3] = [64 << 10, 256 << 10, 1 << 20];

type Outcome<T> = Result<T, Box<dyn Error>>;

/// SplitMix64: the same image and changes on every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn noise(&mut self, buf: &mut [u8]) {
        for word in buf.chunks_mut(8) {
            word.copy_from_slice(&self.next().to_le_bytes()[..word.len()]);
        }
    }

    /// Words from a small vocabulary, which compress like text.
    fn text(&mut self, buf: &mut [u8]) {
        const WORDS: [&str; 16] = [
            "the ", "disk ", "image ", "of ", "a ", "volume ", "and ", "backup ", "file ",
            "system ", "is ", "stored ", "in ", "chunks ", "\r\n", "0x00 ",
        ];
        let mut filled = 0;
        while filled < buf.len() {
            let word = WORDS[self.below(16) as usize].as_bytes();
            let len = word.len().min(buf.len() - filled);
            buf[filled..filled + len].copy_from_slice(&word[..len]);
            filled += len;
        }
    }
}

fn block_position(block: u64) -> SeekFrom {
    SeekFrom::Start(PARTITION_START + block * BLOCK as u64)
}

/// A disk with one partition of an unknown type: 30 % zeros, 30 % text, 30 % noise and 10 %
/// copies of earlier content, by number of pieces.
fn write_image(path: &Path, random: &mut Random) -> io::Result<()> {
    let mut file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    write_tables(&mut file)?;
    let mut block = 0;
    while block < PARTITION_BLOCKS {
        let doubled = 1 << random.below(PIECE_DOUBLINGS);
        let blocks = (doubled + random.below(doubled)).min(PARTITION_BLOCKS - block);
        let piece = piece(&mut file, random, block, blocks)?;
        file.seek(block_position(block))?;
        file.write_all(&piece)?;
        block += blocks;
    }
    file.sync_all()
}

/// The content of the `blocks` blocks from `block` on.
fn piece(file: &mut File, random: &mut Random, block: u64, blocks: u64) -> io::Result<Vec<u8>> {
    let mut piece = vec![0; blocks as usize * BLOCK];
    match random.below(10) {
        0..=2 => {}
        3..=5 => random.text(&mut piece),
        // There is nothing to copy at the start.
        9 if block >= blocks => {
            file.seek(block_position(random.below(block - blocks + 1)))?;
            file.read_exact(&mut piece)?;
        }
        _ => random.noise(&mut piece),
    }
    Ok(piece)
}

fn write_tables(file: &mut File) -> io::Result<()> {
    let end = PARTITION_START + PARTITION_BLOCKS * BLOCK as u64;
    let sectors = (end + PARTITION_START) / SECTOR;
    let entry = Entry {
        type_guid: [1; 16],
        guid: [2; 16],
        first_lba: PARTITION_START / SECTOR,
        last_lba: end / SECTOR - 1,
        attributes: 0,
        name: name("synthetic"),
    };
    file.set_len(sectors * SECTOR)?;
    let table = GptImage::new(SECTOR as usize, sectors, vec![Some(entry)]);
    for (offset, bytes) in table.extents() {
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(&bytes)?;
    }
    Ok(())
}

/// Overwrites 1 % of the blocks of the partition, chosen at random, with noise.
fn change_image(path: &Path, random: &mut Random) -> io::Result<()> {
    let mut file = File::options().write(true).open(path)?;
    let mut changed = HashSet::new();
    let mut noise = [0; BLOCK];
    while (changed.len() as u64) < PARTITION_BLOCKS / 100 {
        let block = random.below(PARTITION_BLOCKS);
        if changed.insert(block) {
            random.noise(&mut noise);
            file.seek(block_position(block))?;
            file.write_all(&noise)?;
        }
    }
    file.sync_all()
}

/// The total size of the files below `path`, which a new repository need not have yet.
fn directory_len(path: &Path) -> io::Result<u64> {
    if !path.try_exists()? {
        return Ok(0);
    }
    let mut len = 0;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        len += if entry.file_type()?.is_dir() {
            directory_len(&entry.path())?
        } else {
            entry.metadata()?.len()
        };
    }
    Ok(len)
}

/// What one run added to the repository, and how long it took.
struct Run {
    chunks: u64,
    index_bytes: u64,
    pack_bytes: u64,
    time: Duration,
}

fn run(image: &Path, repository: &Path) -> Outcome<Run> {
    let lengths = || -> io::Result<(u64, u64)> {
        Ok((
            directory_len(&repository.join("index"))?,
            directory_len(&repository.join("packs"))?,
        ))
    };
    let (index_before, packs_before) = lengths()?;
    let control = Control {
        progress: &|_: Progress| {},
        cancel: &CancelToken::default(),
    };
    let started = Instant::now();
    let source = ImageFile::open(image)?;
    let opened = Repository::open(repository)?;
    let report = backup(&source, &opened, &BackupOptions::default(), &control)?;
    let time = started.elapsed();
    let (index_after, packs_after) = lengths()?;
    Ok(Run {
        chunks: report.new_chunks,
        index_bytes: index_after - index_before,
        pack_bytes: packs_after - packs_before,
        time,
    })
}

fn print_row(chunk_size: u32, label: &str, run: &Run) {
    println!(
        "| {} KiB | {label} | {} | {} | {} | {:.1} s |",
        chunk_size >> 10,
        run.chunks,
        run.index_bytes,
        run.pack_bytes,
        run.time.as_secs_f64(),
    );
}

fn main() -> Outcome<()> {
    let directory = TempDir::new()?;
    let image = directory.path().join("disk.img");
    let mut random = Random(1);
    write_image(&image, &mut random)?;

    let workers = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    println!("{workers} workers\n");
    println!("| Chunk size | Run | New data chunks | Index bytes | Stored bytes | Run time |");
    println!("|---|---|---|---|---|---|");
    let repositories = CHUNK_SIZES.map(|size| (size, directory.path().join(size.to_string())));
    for (chunk_size, repository) in &repositories {
        let options = CreateOptions {
            chunk_size: *chunk_size,
            ..CreateOptions::default()
        };
        Repository::create(repository, &options)?;
        print_row(*chunk_size, "first", &run(&image, repository)?);
    }
    change_image(&image, &mut random)?;
    for (chunk_size, repository) in &repositories {
        print_row(*chunk_size, "after changes", &run(&image, repository)?);
    }
    Ok(directory.close()?)
}
