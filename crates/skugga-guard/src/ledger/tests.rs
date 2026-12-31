use std::fs;

use super::*;

fn entry(path: &str, volume: u64, file: u128) -> Entry {
    Entry {
        path: PathBuf::from(path),
        identity: FileIdentity { volume, file },
    }
}

const TEXT: &str = "skugga vhdx ledger 1
00000000000000ab 000000000000000000000000000000cd /images/a b.vhdx
ffffffffffffffff ffffffffffffffffffffffffffffffff /images/c.vhdx
end
";

#[test]
fn format_stays_as_it_is() {
    let entries = [
        entry("/images/a b.vhdx", 0xAB, 0xCD),
        entry("/images/c.vhdx", u64::MAX, u128::MAX),
    ];
    assert_eq!(render(&entries), TEXT);
    assert_eq!(parse(TEXT.as_bytes()), entries);
    assert_eq!(render(&[]), "skugga vhdx ledger 1\nend\n");
}

#[test]
fn damaged_ledger_is_empty() {
    for end in 0..TEXT.len() {
        assert_eq!(parse(&TEXT.as_bytes()[..end]), [], "cut off at {end}");
    }
    let cases = [
        TEXT.replacen("ledger 1", "ledger 2", 1),
        TEXT.replacen("ab ", "AB ", 1),
        TEXT.replacen("00000000000000ab", "ab", 1),
        TEXT.replacen("00000000000000ab", "+0000000000000ab", 1),
        TEXT.replacen("end\n", "another line\nend\n", 1),
        TEXT.replace('\n', "\r\n"),
        format!("{TEXT}\n"),
        format!("{TEXT}{TEXT}"),
    ];
    for damaged in cases {
        assert_eq!(parse(damaged.as_bytes()), [], "{damaged:?}");
    }
    let mut not_text = TEXT.as_bytes().to_vec();
    let name = TEXT.find("a b.vhdx").unwrap();
    not_text[name] = 0xFF;
    assert_eq!(parse(&not_text), [], "not UTF-8");
}

#[test]
fn identity_stays_with_the_file_and_not_with_the_path() {
    let directory = tempfile::tempdir().unwrap();
    let [path, moved] = ["a", "b"].map(|name| directory.path().join(name));
    assert_eq!(FileIdentity::of(&path).unwrap(), None);
    fs::write(&path, "").unwrap();
    let identity = FileIdentity::of(&path).unwrap().unwrap();
    fs::rename(&path, &moved).unwrap();
    fs::write(&path, "").unwrap();
    assert_eq!(FileIdentity::of(&moved).unwrap(), Some(identity));
    assert_ne!(FileIdentity::of(&path).unwrap(), Some(identity));
}

#[test]
fn path_that_cannot_be_examined_is_an_error() {
    assert!(FileIdentity::of(Path::new("a\0b")).is_err());
}
