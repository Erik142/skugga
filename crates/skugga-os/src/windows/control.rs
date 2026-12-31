//! The one way to ask an open disk or volume something by a control code.

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::ptr;

use windows_sys::Win32::System::IO::DeviceIoControl;

use super::check;

/// Sends a control code. Only the files of this folder can, and the source search lists each that
/// names a code.
pub(super) fn request(file: &File, code: u32, input: &[u32]) -> io::Result<Answer> {
    // Aligned for every structure that is asked for. Large enough for a GPT of usual size, and for
    // a volume of more than a thousand parts. A longer answer is an error.
    let mut buffer = vec![0_u64; 4096];
    let mut returned = 0;
    let input_start = if input.is_empty() {
        ptr::null()
    } else {
        input.as_ptr()
    };
    // SAFETY: the handle is open for as long as `file` is borrowed, and is not used
    // asynchronously, so the call has ended when it returns. Both sizes are those of the buffers
    // in bytes, and an input that is missing has size 0. `returned` is writable and must be given
    // because there is no `OVERLAPPED`.
    check(unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            input_start.cast(),
            u32::try_from(size_of_val(input)).map_err(io::Error::other)?,
            buffer.as_mut_ptr().cast(),
            u32::try_from(size_of_val(buffer.as_slice())).map_err(io::Error::other)?,
            &raw mut returned,
            ptr::null_mut(),
        )
    })?;
    let returned = usize::try_from(returned).map_err(io::Error::other)?;
    let bytes = buffer.iter().flat_map(|word| word.to_ne_bytes());
    Ok(Answer(bytes.take(returned).collect()))
}

/// The bytes that a query returned. What lies beyond them is an error and not a zero.
pub(super) struct Answer(pub(super) Vec<u8>);

impl Answer {
    pub(super) fn bytes<const N: usize>(&self, at: usize) -> io::Result<[u8; N]> {
        let rest = self.0.get(at..).and_then(<[u8]>::first_chunk);
        rest.copied().ok_or_else(too_short)
    }

    pub(super) fn u32(&self, at: usize) -> io::Result<u32> {
        self.bytes(at).map(u32::from_ne_bytes)
    }

    /// A position or size, which Windows keeps as a signed number.
    pub(super) fn length(&self, at: usize) -> io::Result<u64> {
        let length = self.bytes(at).map(i64::from_ne_bytes)?;
        u64::try_from(length).map_err(io::Error::other)
    }

    /// The text at the position that is stored at `field`. Position 0 means that there is none.
    pub(super) fn text(&self, field: usize) -> io::Result<Option<String>> {
        let at = usize::try_from(self.u32(field)?).map_err(io::Error::other)?;
        if at == 0 {
            return Ok(None);
        }
        let rest = self.0.get(at..).ok_or_else(too_short)?;
        let end = rest.iter().position(|&byte| byte == 0);
        let text = &rest[..end.ok_or_else(too_short)?];
        // One character for each byte, so that two different texts never look the same.
        Ok(Some(text.iter().copied().map(char::from).collect()))
    }
}

fn too_short() -> io::Error {
    io::Error::other("the answer is too short")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_that_is_negative_or_cut_off_is_an_error() {
        let mut negative = Answer(vec![0xFF; 8]);
        assert!(negative.length(0).is_err());
        negative.0.pop();
        assert!(negative.length(0).is_err());
    }
}
