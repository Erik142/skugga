//! The program loads the libraries that it is linked with from System32 only.
#![cfg(all(windows, target_env = "msvc"))]

use std::fs;

fn number(image: &[u8], at: usize, len: usize) -> usize {
    let bytes = image[at..at + len].iter().rev();
    bytes.fold(0, |number, byte| number << 8 | usize::from(*byte))
}

/// Where in the file the byte is that is loaded to `address`.
fn in_file(image: &[u8], header: usize, address: usize) -> usize {
    let first = header + 24 + number(image, header + 20, 2);
    let mut sections = (0..number(image, header + 6, 2)).map(|it| first + 40 * it);
    let section = sections.find(|section| {
        let start = number(image, section + 12, 4);
        (start..start + number(image, section + 8, 4)).contains(&address)
    });
    let section = section.expect("the address is in a section");
    number(image, section + 20, 4) + address - number(image, section + 12, 4)
}

#[test]
fn linked_libraries_come_from_system32_only() {
    /// Of the optional header of a 64 bit program, and of the load configuration.
    const LOAD_CONFIG_ENTRY: usize = 24 + 112 + 10 * 8;
    const DEPENDENT_LOAD_FLAGS: usize = 0x4E;
    let image = fs::read(env!("CARGO_BIN_EXE_skugga")).unwrap();
    let header = number(&image, 0x3C, 4);
    assert_eq!(number(&image, header + 24, 2), 0x20B, "a 64 bit program");
    let address = number(&image, header + LOAD_CONFIG_ENTRY, 4);
    let config = in_file(&image, header, address);
    assert_eq!(number(&image, config + DEPENDENT_LOAD_FLAGS, 2), 0x800);
}
