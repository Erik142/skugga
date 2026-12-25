//! Whether `$LogFile` shows that the volume was closed cleanly.
//!
//! The layout is that of `logfile.h` and `logfile.c` in ntfs-3g. Unlike there, both
//! restart pages must be valid, and one that chkdsk has changed is not.

use crate::Error;
use crate::ntfs::boot::field;
use crate::ntfs::record::{Content, undo_fixups};
use crate::ntfs::volume::Failure;
use crate::source::BlockSource;

/// Two restart pages and 48 pages of records.
const MIN_LEN: u64 = 50 * 4096;
/// How much of an empty log is checked at once.
const PIECE_LEN: usize = 64 << 10;

/// The fixup table of a larger page does not fit before the end of its first 512 bytes.
const PAGE_SIZES: [usize; 8] = [512, 1024, 2048, 4096, 8192, 16_384, 32_768, 65_536];

const SIGNATURE: &[u8] = b"RSTR";
/// Fields of a restart page.
const FIXUP_OFFSET: usize = 4;
const FIXUP_COUNT: usize = 6;
const PAGE_SIZE: usize = 16;
const AREA_OFFSET: usize = 24;
const MINOR_VERSION: usize = 26;
const MAJOR_VERSION: usize = 28;
/// Fields of its restart area.
const CURRENT_LSN: usize = 0;
const CLIENTS: usize = 8;
const FIRST_FREE: usize = 10;
const FIRST_IN_USE: usize = 12;
const FLAGS: usize = 14;
const AREA_LEN: usize = 20;
const CLIENTS_OFFSET: usize = 22;
const AREA_HEADER_LEN: usize = 48;

const CLIENT_LEN: usize = 160;
const NO_CLIENT: usize = 0xFFFF;
const MARKED_CLEAN: usize = 2;
/// The restart area up to its clients ends before the first replaced bytes.
const MAX_CLIENTS_START: usize = 510;

/// Fails if clusters may be in use that `$Bitmap` does not show yet.
pub(crate) fn check_closed(source: &dyn BlockSource, log: &Content) -> Result<(), Failure> {
    if !log.holds(MIN_LEN) || !log.runs.covers(log.len) {
        return Err("the volume was not closed cleanly: $LogFile has an impossible size".into());
    }
    let mut head = [0; PAGE_SIZE + 4];
    log.runs.read(source, 0, &mut head)?;
    let pages = if head.starts_with(SIGNATURE) {
        read_restart_pages(source, log, &head)?
    } else if is_empty(source, log)? {
        return Ok(());
    } else {
        None
    };
    let (first, second) = pages.ok_or(
        "the volume was not closed cleanly: \
         $LogFile is not empty and has no two valid restart pages",
    )?;

    // With the same number, neither page is known to be the newer one.
    if second.lsn >= first.lsn {
        second.expect_clean()?;
    }
    if first.lsn >= second.lsn {
        first.expect_clean()?;
    }
    Ok(())
}

/// Whether every byte is 0xFF.
fn is_empty(source: &dyn BlockSource, log: &Content) -> Result<bool, Error> {
    // What was never written reads as zeros.
    if !log.holds(log.len) {
        return Ok(false);
    }
    let mut piece = vec![0; PIECE_LEN];
    for start in (0..log.len).step_by(PIECE_LEN) {
        let left = usize::try_from(log.len - start).unwrap_or(usize::MAX);
        let piece = &mut piece[..left.min(PIECE_LEN)];
        log.runs.read(source, start, piece)?;
        if piece.iter().any(|&byte| byte != 0xFF) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Returns `None` unless both pages are valid. `head` is the start of the first one.
fn read_restart_pages(
    source: &dyn BlockSource,
    log: &Content,
    head: &[u8],
) -> Result<Option<(RestartPage, RestartPage)>, Error> {
    let stated = field(head, PAGE_SIZE).map(u32::from_le_bytes);
    let Some(size) = PAGE_SIZES
        .into_iter()
        .find(|&size| u32::try_from(size).ok() == stated)
    else {
        return Ok(None);
    };
    // Both are inside the minimum length.
    let mut first = vec![0; 2 * size];
    log.runs.read(source, 0, &mut first)?;
    let second = first.split_off(size);
    Ok(RestartPage::parse(first).zip(RestartPage::parse(second)))
}

struct RestartPage {
    lsn: i64,
    /// Major and minor.
    version: (usize, usize),
    in_use: bool,
    marked_clean: bool,
}

impl RestartPage {
    /// Fails unless the page says that the volume was closed cleanly.
    fn expect_clean(&self) -> Result<(), Failure> {
        if self.version != (1, 1) {
            return Err(
                "the volume was not closed cleanly: $LogFile has another version, \
                    as after hibernation or a fast startup"
                    .into(),
            );
        }
        if self.in_use && !self.marked_clean {
            return Err("the volume was not closed cleanly: $LogFile is still open".into());
        }
        Ok(())
    }

    /// Returns `None` if the page is damaged, or something in it lies outside of it.
    fn parse(mut page: Vec<u8>) -> Option<Self> {
        if !page.starts_with(SIGNATURE) {
            return None;
        }
        undo_fixups(&mut page)?;
        let page_size = u32::from_le_bytes(field(&page, PAGE_SIZE)?);
        let fixups_end = number(&page, FIXUP_OFFSET)? + 2 * number(&page, FIXUP_COUNT)?;
        let start = number(&page, AREA_OFFSET)?;
        let clients_start = start + number(page.get(start..)?, CLIENTS_OFFSET)?;
        let valid = usize::try_from(page_size).ok()? == page.len()
            && start.is_multiple_of(8)
            && start >= fixups_end
            && clients_start.is_multiple_of(8)
            && (start + AREA_HEADER_LEN..=MAX_CLIENTS_START).contains(&clients_start);
        if !valid {
            return None;
        }

        let area = page.get(start..)?;
        let first_in_use = check_clients(area)?;
        Some(Self {
            lsn: i64::from_le_bytes(field(area, CURRENT_LSN)?),
            version: (number(&page, MAJOR_VERSION)?, number(&page, MINOR_VERSION)?),
            in_use: first_in_use != NO_CLIENT,
            marked_clean: number(area, FLAGS)? & MARKED_CLEAN != 0,
        })
    }
}

/// Returns the first client in use, or `NO_CLIENT`. `area` ends with the page.
fn check_clients(area: &[u8]) -> Option<usize> {
    let clients = number(area, CLIENTS)?;
    let end = number(area, CLIENTS_OFFSET)? + clients * CLIENT_LEN;
    let len = number(area, AREA_LEN)?;
    let first_free = number(area, FIRST_FREE)?;
    let first_in_use = number(area, FIRST_IN_USE)?;
    let exists = |client| client == NO_CLIENT || client < clients;
    (end <= len && len <= area.len() && exists(first_free) && exists(first_in_use))
        .then_some(first_in_use)
}

/// Reads 16 bits.
fn number(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u16::from_le_bytes(field(bytes, offset)?).into())
}
