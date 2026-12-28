//! What `std` does not offer in a safe or stable way.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::Path;

use crate::report::error_code;

pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
pub const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Values of `FILE_INFO_BY_HANDLE_CLASS`.
pub const FILE_BASIC_INFO: i32 = 0;
pub const FILE_STANDARD_INFO: i32 = 1;
pub const FILE_STREAM_INFO: i32 = 7;
pub const FILE_ID_INFO: i32 = 18;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandleEx(
        file: RawHandle,
        class: i32,
        information: *mut c_void,
        size: u32,
    ) -> i32;
}

/// Asks for one kind of information about an open file. The buffer is aligned for all of them.
pub fn query(file: &File, class: i32) -> io::Result<[u64; 128]> {
    let mut buffer = [0_u64; 128];
    // SAFETY: the handle is open while `file` is borrowed, and the call writes at most the size
    // that it is given, which is that of the buffer.
    let succeeded = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
        )
    };
    if succeeded == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

/// Volume serial number and 128-bit file id, in the order of memory.
#[derive(Clone, Copy, PartialEq)]
pub struct Identity {
    pub volume: u64,
    pub file: [u64; 2],
}

/// Of a file or a directory. Follows links and mount points.
pub fn identity(path: &Path) -> io::Result<Identity> {
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    let [volume, low, high, ..] = query(&options.open(path)?, FILE_ID_INFO)?;
    Ok(Identity {
        volume,
        file: [low, high],
    })
}

/// How far flushing a directory got.
pub enum Flushed {
    Done,
    NotOpened(io::Error),
    Refused(io::Error),
}

impl Flushed {
    pub fn text(&self) -> String {
        match self {
            Self::Done => "ok".to_owned(),
            Self::NotOpened(error) => format!("open:{}", error_code(error)),
            Self::Refused(error) => format!("flush:{}", error_code(error)),
        }
    }
}

/// Opens a directory, with write access or without, and flushes it. Changes nothing in it.
pub fn flush_directory(path: &Path, writable: bool) -> Flushed {
    let mut options = OpenOptions::new();
    options.read(!writable).write(writable);
    options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    match options.open(path) {
        Err(error) => Flushed::NotOpened(error),
        Ok(directory) => match directory.sync_all() {
            Err(error) => Flushed::Refused(error),
            Ok(()) => Flushed::Done,
        },
    }
}
