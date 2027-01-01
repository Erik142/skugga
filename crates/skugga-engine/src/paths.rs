//! What the path of an image names, judged by its text alone and so before anything is opened.
//!
//! Only Windows takes some paths as those of a device or of a stream in a file, and opening a
//! device can already have effects. The rules follow
//! <https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file>.

use std::ffi::OsStr;
use std::path::Path;

use crate::Error;

/// What a path can name instead of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Special {
    Device,
    /// An alternate data stream. The file that it is a part of can have any number of names.
    Stream,
}

/// On Windows, refuses a path of a device or of a stream with [`Error::InvalidArgument`]. Other
/// systems have no such paths.
pub(crate) fn expect_file_path(path: &Path) -> Result<(), Error> {
    if !cfg!(windows) {
        return Ok(());
    }
    let detail = match classify(path.as_os_str().as_encoded_bytes()) {
        None => return Ok(()),
        Some(Special::Device) => "the path names a device",
        Some(Special::Stream) => "the path names an alternate data stream",
    };
    Err(Error::InvalidArgument {
        detail: detail.into(),
    })
}

/// Whether Windows leaves out the end of a name, so that it leads to a file with another one.
pub(crate) fn loses_its_end(name: &OsStr) -> bool {
    let name = name.as_encoded_bytes();
    without_end(name).len() < name.len()
}

/// The separators and all names that are looked for here are ASCII or valid UTF-8, so it does not
/// matter how other parts of a path are encoded.
fn classify(path: &[u8]) -> Option<Special> {
    let Some(names) = below_root(path) else {
        return Some(Special::Device);
    };
    // Each one, because the directory of a target is opened too.
    if names.split(is_separator).any(is_reserved) {
        return Some(Special::Device);
    }
    names.contains(&b':').then_some(Special::Stream)
}

/// What follows the drive or the share in a path. `None` if it starts with neither, but in the
/// namespace of the devices.
fn below_root(path: &[u8]) -> Option<&[u8]> {
    if let Some(verbatim) = path.strip_prefix(br"\\?\") {
        return match verbatim {
            // Without the separator, this is the volume itself.
            [letter, b':', b'\\', names @ ..] if letter.is_ascii_alphabetic() => Some(names),
            [b'U' | b'u', b'N' | b'n', b'C' | b'c', b'\\', share @ ..] => below_share(share),
            _ => None,
        };
    }
    match path {
        [first, second, share @ ..] if is_separator(first) && is_separator(second) => {
            below_share(share)
        }
        // `\??\` is what the system itself puts before a path.
        [first, b'?', b'?', ..] if is_separator(first) => None,
        [letter, b':', names @ ..] if letter.is_ascii_alphabetic() => Some(names),
        _ => Some(path),
    }
}

/// What follows `server\share`. `None` if these are not the names of a server and a directory.
fn below_share(path: &[u8]) -> Option<&[u8]> {
    /// Lead to the pipes and mailslots of a server. No directory can be shared under these names.
    const NO_DIRECTORIES: [&str; 3] = ["pipe", "mailslot", "IPC$"];
    let (server, path) = split_name(path);
    let (share, names) = split_name(path);
    // `\\.\` and `\\?\` are the devices of this computer.
    let is_device =
        matches!(server, b"" | b"." | b"?") || is_any(without_end(share), &NO_DIRECTORIES);
    (!is_device).then_some(names)
}

/// The first name in a path and what follows it.
fn split_name(path: &[u8]) -> (&[u8], &[u8]) {
    let start = path.iter().position(|byte| !is_separator(byte));
    let path = &path[start.unwrap_or(path.len())..];
    let end = path.iter().position(is_separator);
    path.split_at(end.unwrap_or(path.len()))
}

/// Whether a name is that of a device in every directory, whatever extension it has.
fn is_reserved(name: &[u8]) -> bool {
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    let mut parts = name.split(|byte| matches!(byte, b'.' | b':'));
    let stem = without_end(parts.next().unwrap_or_default());
    let port = stem.split_at_checked(3);
    is_any(stem, &DEVICES)
        || port.is_some_and(|(kind, number)| is_any(kind, &["COM", "LPT"]) && is_port(number))
}

/// The digits from 1 to 9, and those of them that ISO 8859-1 has as superscripts.
fn is_port(number: &[u8]) -> bool {
    let superscripts = ["¹", "²", "³"];
    matches!(number, [b'1'..=b'9']) || superscripts.iter().any(|it| it.as_bytes() == number)
}

fn is_any(name: &[u8], names: &[&str]) -> bool {
    names
        .iter()
        .any(|it| name.eq_ignore_ascii_case(it.as_bytes()))
}

/// A name without the dots and spaces that Windows leaves out.
fn without_end(mut name: &[u8]) -> &[u8] {
    while let [rest @ .., b'.' | b' '] = name {
        name = rest;
    }
    name
}

const fn is_separator(byte: &u8) -> bool {
    matches!(byte, b'\\' | b'/')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_all(paths: &[&str], expected: Option<Special>) {
        for path in paths {
            assert_eq!(classify(path.as_bytes()), expected, "{path}");
        }
    }

    #[test]
    fn device_prefixes_are_devices() {
        let devices = [
            r"\\.\PhysicalDrive9999",
            r"\\.\X:",
            r"\\.\X:\disk.img",
            r"\\.\pipe\name",
            r"\\.\",
            r"\\.",
            "//./PhysicalDrive9999",
            r"\/.\PhysicalDrive9999",
            r"\\\.\PhysicalDrive9999",
            r"\\?\PhysicalDrive9999",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\disk.img",
            r"\\?\GLOBALROOT\Device\Null",
            r"\\?\globalroot\Device\Null",
            r"\\?\pipe\name",
            r"\\?\",
            r"\\?",
            // With other separators, this is the same as `\\.\`.
            "//?/C:/disk.img",
            r"\??\C:\disk.img",
            r"\??\PhysicalDrive9999",
        ];
        assert_all(&devices, Some(Special::Device));
    }

    /// Without a separator after it, the letter is the volume and not its root directory.
    #[test]
    fn verbatim_path_without_a_root_is_a_device() {
        let devices = [r"\\?\X:", r"\\?\X:disk.img", r"\\?\X:/disk.img", r"\\?\1:\"];
        assert_all(&devices, Some(Special::Device));
        assert_all(&[r"\\?\UNC", r"\\?\UNC\", r"\\"], Some(Special::Device));
        assert_all(&[r"\\?\UNC\.\X:"], Some(Special::Device));
    }

    #[test]
    fn shares_for_pipes_are_devices() {
        let devices = [
            r"\\server\pipe\name",
            r"\\server\PIPE\name",
            r"\\server\pipe.\name",
            r"\\server\\pipe\name",
            "//server/mailslot/name",
            r"\\server\IPC$\name",
            r"\\?\UNC\server\pipe\name",
            r"\\?\unc\server\pipe\name",
        ];
        assert_all(&devices, Some(Special::Device));
    }

    #[test]
    fn reserved_names_are_devices() {
        let numbered = ["COM", "LPT"].into_iter().flat_map(|port| {
            let numbers = "123456789¹²³".chars();
            numbers.map(move |number| format!("{port}{number}"))
        });
        let names = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
        for name in names.map(String::from).into_iter().chain(numbered) {
            let lower = name.to_lowercase();
            let paths = [
                name.clone(),
                lower.clone(),
                format!("{name}."),
                format!("{name} "),
                format!("{name} . ."),
                format!("{name}:"),
                format!("{name}:stream"),
                format!("{name}.img"),
                format!("{name}.tar.gz"),
                format!("{name} .img"),
                format!(r".\{name}"),
                format!(r"C:\images\{lower}"),
                format!("C:/images/{name}"),
                format!("C:{name}"),
                format!(r"\{name}"),
                format!(r"C:\{name}\disk.img"),
                format!(r"C:\{name}\"),
                format!(r"\\server\share\{name}"),
                format!(r"\\?\C:\{name}"),
                format!(r"\\?\UNC\server\share\{name}"),
            ];
            assert_all(&paths.each_ref().map(String::as_str), Some(Special::Device));
        }
    }

    #[test]
    fn colon_that_follows_no_drive_starts_a_stream() {
        let streams = [
            "disk.img:stream",
            "disk.img:stream:$DATA",
            "disk.img::$DATA",
            "disk.img:",
            ":stream",
            r".\d:stream",
            r"C:\disk.img:stream",
            r"C:/disk.img:stream",
            "C:disk.img:stream",
            r"C:\images::$INDEX_ALLOCATION\disk.img",
            r"C:\images\C:disk.img",
            r"\\server\share\disk.img:stream",
            r"\\?\C:\disk.img:stream",
            r"\\?\UNC\server\share\disk.img:stream",
            "é:stream",
        ];
        assert_all(&streams, Some(Special::Stream));
    }

    #[test]
    fn paths_of_files_are_neither() {
        let files = [
            "",
            ".",
            "disk.img",
            r"..\disk.img",
            r"C:\disk.img",
            r"c:\images\disk.img",
            "C:/images/disk.img",
            "C:disk.img",
            r"C:\",
            r"\images\disk.img",
            r"\\server\share\disk.img",
            r"\\server\C$\images\disk.img",
            "//server/share/disk.img",
            r"\\?\C:\images\disk.img",
            r"\\?\c:\disk.img",
            r"\\?\UNC\server\share\disk.img",
            // Names of a server and a share are not looked up as those of devices.
            r"\\nul\con\disk.img",
            r"\\server\pipes\disk.img",
            // Similar to reserved names.
            "NULL",
            "NUL-disk.img",
            "disk.NUL",
            ".NUL",
            "CONSOLE",
            "CONIN",
            "COM",
            "COM0",
            "COM10",
            "COM⁴",
            "LPT.1",
            "LPTX",
            "pipe",
            "Volume{00000000-0000-0000-0000-000000000000}",
            "disk.img.",
            "ü.img",
        ];
        assert_all(&files, None);
    }

    #[test]
    fn dots_and_spaces_at_the_end_are_lost() {
        for name in ["disk.img.", "disk.img ", "disk.img. .", "..."] {
            assert!(loses_its_end(OsStr::new(name)), "{name:?}");
        }
        for name in ["disk.img", " disk", ".disk", "a. b", "disk.img\u{a0}"] {
            assert!(!loses_its_end(OsStr::new(name)), "{name:?}");
        }
    }

    #[test]
    fn only_windows_refuses_such_paths() {
        for path in ["NUL", "disk.img:stream", r"\\.\X:"] {
            let result = expect_file_path(Path::new(path));
            assert_eq!(result.is_err(), cfg!(windows), "{path}: {result:?}");
        }
        expect_file_path(Path::new("disk.img")).unwrap();
    }
}
