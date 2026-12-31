//! Kept apart from the calls, so that its rule is tested on every system.

/// Whether both paths start with the same drive letter and its root folder.
pub(crate) fn on_one_drive(first: &str, second: &str) -> bool {
    drive(first).is_some_and(|it| drive(second) == Some(it))
}

fn drive(path: &str) -> Option<u8> {
    match path.as_bytes() {
        [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_two_whole_paths_with_one_letter_are_on_one_drive() {
        assert!(on_one_drive(r"C:\ProgramData", r"C:\Windows"));
        assert!(on_one_drive(r"c:\ProgramData", r"C:\Windows"));
        for folder in [
            r"D:\ProgramData",
            r"\ProgramData",
            "C:ProgramData",
            "ProgramData",
            r"%SystemDrive%\ProgramData",
            r"\\server\C:\ProgramData",
            "",
        ] {
            assert!(!on_one_drive(folder, r"C:\Windows"), "{folder}");
            assert!(!on_one_drive(r"C:\Windows", folder), "{folder}");
        }
        // Two paths without a letter are not on one drive either.
        assert!(!on_one_drive("ProgramData", "Windows"));
    }
}
