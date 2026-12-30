//! Calls into Windows. Nothing here can ask for write access to a disk: [`Access`] has no such
//! level, and [`disk::Query`] is a closed list of requests that only read.

pub mod disk;
pub mod security;
pub mod virtual_disk;
pub mod volume;

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::FILE_READ_DATA;
use windows_sys::core::{BOOL, PCWSTR};

/// Windows adds reading attributes to both.
#[derive(Debug, Clone, Copy)]
pub enum Access {
    None,
    /// Some queries need it. Nothing is ever read with it.
    ReadData,
}

/// Opens what exists and shares it with everyone.
pub fn open(path: &Path, access: Access) -> io::Result<File> {
    let mask = match access {
        Access::None => 0,
        Access::ReadData => FILE_READ_DATA,
    };
    OpenOptions::new().access_mode(mask).open(path)
}

/// What a query returned. Reading beyond its end is an error, not a panic.
pub struct Answer(Vec<u8>);

impl Answer {
    /// The first `length` bytes of a buffer that was aligned for the query.
    fn new(words: &[u64], length: usize) -> Self {
        let bytes = words.iter().flat_map(|word| word.to_ne_bytes());
        Self(bytes.take(length).collect())
    }

    fn array<const N: usize>(&self, at: usize) -> io::Result<[u8; N]> {
        let bytes = at.checked_add(N).and_then(|end| self.0.get(at..end));
        let bytes = bytes.and_then(|it| it.try_into().ok());
        let length = self.0.len();
        bytes.ok_or_else(|| io::Error::other(format!("{N} bytes at {at}, but it has {length}")))
    }

    pub fn byte(&self, at: usize) -> io::Result<u8> {
        self.array::<1>(at).map(|[byte]| byte)
    }

    pub fn u16(&self, at: usize) -> io::Result<u16> {
        self.array(at).map(u16::from_ne_bytes)
    }

    pub fn u32(&self, at: usize) -> io::Result<u32> {
        self.array(at).map(u32::from_ne_bytes)
    }

    pub fn u64(&self, at: usize) -> io::Result<u64> {
        self.array(at).map(u64::from_ne_bytes)
    }

    pub fn guid(&self, at: usize) -> io::Result<String> {
        let (one, two, three) = (self.u32(at)?, self.u16(at + 4)?, self.u16(at + 6)?);
        let rest = u64::from_be_bytes(self.array(at + 8)?);
        let (four, five) = (rest >> 48, rest & 0xFFFF_FFFF_FFFF);
        Ok(format!(
            "{{{one:08x}-{two:04x}-{three:04x}-{four:04x}-{five:012x}}}"
        ))
    }

    pub fn hex(&self, at: usize, length: usize) -> String {
        let bytes = self.0.iter().skip(at).take(length);
        bytes.map(|byte| format!("{byte:02x}")).collect()
    }

    /// Bytes up to a zero, with what is not printable escaped.
    pub fn ascii(&self, at: usize) -> String {
        let bytes = self.0.iter().skip(at).take_while(|byte| **byte != 0);
        let bytes: Vec<u8> = bytes.copied().collect();
        bytes.escape_ascii().to_string()
    }

    /// UTF-16 to the end, or to the first of two zeros. A single zero becomes `;`.
    pub fn wide_list(&self, at: usize) -> String {
        let (units, _) = self.0.get(at..).unwrap_or_default().as_chunks::<2>();
        let units: Vec<u16> = units.iter().map(|it| u16::from_ne_bytes(*it)).collect();
        let names = units
            .split(|unit| *unit == 0)
            .take_while(|it| !it.is_empty());
        names
            .map(String::from_utf16_lossy)
            .collect::<Vec<_>>()
            .join(";")
    }
}

/// With a zero at the end.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// # Safety
/// `text` is null, or points to UTF-16 that ends with a zero and does not change meanwhile.
unsafe fn text_at(text: PCWSTR) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the caller promises a zero at the end, and no unit after it is read.
    let length = (0..)
        .take_while(|at| unsafe { *text.add(*at) } != 0)
        .count();
    // SAFETY: these units were all read just now.
    let units = unsafe { std::slice::from_raw_parts(text, length) };
    Some(String::from_utf16_lossy(units))
}

/// For calls that return zero on failure.
fn succeeded(result: BOOL) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// For calls that return the error code.
fn code(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.cast_signed()))
    }
}
