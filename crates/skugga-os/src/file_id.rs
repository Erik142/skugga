//! Kept apart from the calls, so that its rule is tested on every system.

use std::io;

/// Which file or directory something is, whatever path led to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    pub volume_serial: u64,
    pub file_id: [u8; 16],
}

/// What file systems without such ids answer, and what they answer for a file that they cannot
/// give a unique one (MS-FSCC 2.1.10).
const NO_ID: [[u8; 16]; 2] = [[0; 16], [0xFF; 16]];

/// Turns a refused query, and an answer that identifies nothing, into
/// [`io::ErrorKind::Unsupported`].
pub(crate) fn expect_id(answer: io::Result<FileId>) -> io::Result<FileId> {
    let unsupported = io::ErrorKind::Unsupported;
    let id = answer.map_err(|error| io::Error::new(unsupported, error))?;
    if NO_ID.contains(&id.file_id) {
        return Err(io::Error::new(
            unsupported,
            "the file system has no file id",
        ));
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn id(file_id: [u8; 16]) -> FileId {
        FileId {
            volume_serial: 7,
            file_id,
        }
    }

    #[test]
    fn a_missing_identity_is_unsupported() {
        let refused = |code| Err(io::Error::from_raw_os_error(code));
        let answers = [
            ("all zero", Ok(id([0; 16]))),
            ("all ones", Ok(id([0xFF; 16]))),
            ("error 1", refused(1)),
            ("error 50", refused(50)),
            ("error 87", refused(87)),
        ];

        for (name, answer) in answers {
            let error = expect_id(answer).expect_err(name);
            assert_eq!(error.kind(), io::ErrorKind::Unsupported, "{name}");
        }
    }

    #[test]
    fn any_other_identity_is_passed_on() {
        let mut last = [0; 16];
        last[15] = 1;
        for file_id in [last, [1; 16]] {
            assert_eq!(expect_id(Ok(id(file_id))).unwrap(), id(file_id));
        }
        // The identity of a volume without a serial number still tells its files apart.
        let no_serial = FileId {
            volume_serial: 0,
            file_id: last,
        };
        assert_eq!(expect_id(Ok(no_serial)).unwrap(), no_serial);
    }
}
