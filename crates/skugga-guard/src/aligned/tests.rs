use std::cell::RefCell;
use std::io::ErrorKind;
use std::ops::Range;

use super::*;

const SECTOR: usize = 512;
const DISK: usize = 3 * PIECE;

/// A disk that takes only what Windows takes past its cache.
struct Strict {
    content: RefCell<Vec<u8>>,
    calls: RefCell<Vec<Range<usize>>>,
    /// The most that one call transfers.
    most: usize,
}

impl Strict {
    fn new(most: usize) -> Self {
        let content = (0..DISK).map(|at| pattern(at, 1)).collect();
        Self {
            content: RefCell::new(content),
            calls: RefCell::default(),
            most,
        }
    }

    /// The range that the call transfers.
    fn take(&self, offset: u64, buffer: &[u8]) -> Range<usize> {
        let start = usize::try_from(offset).unwrap();
        assert_eq!(buffer.as_ptr().align_offset(4096), 0, "address");
        assert_eq!(start % SECTOR, 0, "position");
        assert_eq!(buffer.len() % SECTOR, 0, "length");
        let range = start..start + buffer.len().min(self.most).min(DISK - start);
        self.calls.borrow_mut().push(range.clone());
        range
    }

    fn read(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let range = self.take(offset, buffer);
        let len = range.len();
        buffer[..len].copy_from_slice(&self.content.borrow()[range]);
        Ok(len)
    }

    fn write(&self, offset: u64, data: &[u8]) -> io::Result<usize> {
        let range = self.take(offset, data);
        let len = range.len();
        self.content.borrow_mut()[range].copy_from_slice(&data[..len]);
        Ok(len)
    }

    /// The calls follow each other, and are together exactly the range.
    fn assert_touched(&self, range: &Range<usize>) {
        let calls = self.calls.borrow();
        let mut next = range.start;
        for call in calls.iter() {
            assert_eq!(call.start, next, "{range:?}: {calls:?}");
            next = call.end;
        }
        assert_eq!(next, range.end, "{range:?}: {calls:?}");
    }
}

/// Differs between neighbouring sectors, and for each `seed`.
fn pattern(at: usize, seed: usize) -> u8 {
    u8::try_from((at + at / SECTOR * 7 + seed * 101) % 251).unwrap()
}

const RANGES: [Range<usize>; 7] = [
    0..SECTOR,
    SECTOR..2 * SECTOR,
    7 * SECTOR..24 * SECTOR,
    0..PIECE,
    SECTOR..PIECE + 2 * SECTOR,
    SECTOR..DISK - SECTOR,
    DISK - SECTOR..DISK,
];

/// Each range with a buffer of the caller that is not aligned, and with a disk that transfers less
/// than it was asked for.
fn for_each_case(test: impl Fn(Range<usize>, usize, Strict)) {
    for range in RANGES {
        let less = 5 * SECTOR;
        for (shift, most) in [(0, DISK), (1, DISK), (513, DISK), (0, less), (1, less)] {
            test(range.clone(), shift, Strict::new(most));
        }
    }
}

#[test]
fn write_changes_exactly_the_range() {
    for_each_case(|range, shift, disk| {
        let mut expected = disk.content.borrow().clone();
        for at in range.clone() {
            expected[at] = pattern(at, 2);
        }
        let mut data = vec![0; shift];
        data.extend_from_slice(&expected[range.clone()]);

        let start = u64::try_from(range.start).unwrap();
        write(start, &data[shift..], |at, piece| disk.write(at, piece)).unwrap();

        disk.assert_touched(&range);
        assert!(*disk.content.borrow() == expected, "{range:?}, {shift}");
    });
}

#[test]
fn read_returns_exactly_the_range() {
    for_each_case(|range, shift, disk| {
        let mut buf = vec![0; shift + range.len()];
        let start = u64::try_from(range.start).unwrap();
        read(start, &mut buf[shift..], |at, piece| disk.read(at, piece)).unwrap();

        disk.assert_touched(&range);
        let expected = &disk.content.borrow()[range.clone()];
        assert!(buf[shift..] == *expected, "{range:?}, {shift}");
        assert!(buf[..shift].iter().all(|&byte| byte == 0), "{range:?}");
    });
}

#[test]
fn end_of_the_disk_and_an_error_end_it() {
    let disk = Strict::new(DISK);
    let last = u64::try_from(DISK - SECTOR).unwrap();
    let mut sectors = [0; 2 * SECTOR];
    let error = read(last, &mut sectors, |at, piece| disk.read(at, piece)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
    let error = write(last, &sectors, |at, piece| disk.write(at, piece)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WriteZero);

    let gone = || Err(ErrorKind::NotConnected.into());
    let error = read(0, &mut sectors, |_, _| gone()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotConnected);
    let error = write(0, &sectors, |_, _| gone()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotConnected);
}

#[test]
fn nothing_is_asked_for_an_empty_range() {
    read(0, &mut [], |_, _| unreachable!()).unwrap();
    write(0, &[], |_, _| unreachable!()).unwrap();
}
