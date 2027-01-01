//! The one way to ask an open disk or volume something by a control code.

use std::fs::File;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::ptr;

use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
use windows_sys::Win32::System::IO::DeviceIoControl;

use super::{check, has_code};
use crate::answer::Answer;

/// In bytes. Enough for a GPT of usual size, and for a volume of more than a thousand parts.
const USUAL_CAPACITY: usize = 1 << 15;

/// Sends a control code. Only the files of this folder can, and the source search lists each that
/// names a code. An answer that is longer than usual is an error.
pub(super) fn request(file: &File, code: u32, input: &[u32]) -> io::Result<Answer> {
    let (result, answer) = send(file, code, input, USUAL_CAPACITY)?;
    result.map(|()| answer)
}

/// Asks for the part of a long answer that starts where `input` says and has at most `capacity`
/// bytes. That there is more is no error.
pub(super) fn request_part(
    file: &File,
    code: u32,
    input: i64,
    capacity: usize,
) -> io::Result<Answer> {
    match send(file, code, &[input], capacity)? {
        (Err(error), _) if !has_code(&error, ERROR_MORE_DATA) => Err(error),
        (_, answer) => Ok(answer),
    }
}

/// Returns what Windows says about the call, and what it wrote, which can be a part of the answer
/// if the call failed.
fn send<T: Copy>(
    file: &File,
    code: u32,
    input: &[T],
    capacity: usize,
) -> io::Result<(io::Result<()>, Answer)> {
    // Aligned for every structure that is asked for.
    let mut buffer = vec![0_u64; capacity.div_ceil(size_of::<u64>())];
    let mut returned = 0;
    let input_start = if input.is_empty() {
        ptr::null()
    } else {
        input.as_ptr()
    };
    let input_size = u32::try_from(size_of_val(input)).map_err(io::Error::other)?;
    let capacity = u32::try_from(capacity).map_err(io::Error::other)?;
    // SAFETY: the handle is open for as long as `file` is borrowed, and is not used
    // asynchronously, so the call has ended when it returns. The input is readable for its size,
    // and one that is missing has size 0. The buffer is writable for `capacity` bytes. `returned`
    // is writable and must be given because there is no `OVERLAPPED`.
    let result = check(unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            code,
            input_start.cast(),
            input_size,
            buffer.as_mut_ptr().cast(),
            capacity,
            &raw mut returned,
            ptr::null_mut(),
        )
    });
    let returned = usize::try_from(returned).map_err(io::Error::other)?;
    let bytes = buffer.iter().flat_map(|word| word.to_ne_bytes());
    Ok((result, Answer(bytes.take(returned).collect())))
}
