use skugga_format::blob::{BlobId, BlobInfo, BlobType, Encoding, RECORD_HEADER_LEN};

use super::*;

const HEADER: u64 = RECORD_HEADER_LEN as u64;
const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;

/// A record of `len` bytes at `start` that decodes to `raw_len` bytes. It is needed for its start.
fn stored(pack: u8, start: u64, len: u64, raw_len: u64) -> Stored<u64> {
    let info = BlobInfo {
        blob_type: BlobType::Data,
        encoding: Encoding::Zstd,
        raw_len: raw_len.try_into().unwrap(),
        stored_len: (len - HEADER).try_into().unwrap(),
        id: BlobId::from_bytes([pack; 32]),
    };
    let offset = start.try_into().unwrap();
    Stored {
        pack: ObjectId::from_bytes([pack; 16]),
        entry: PackEntry { offset, info },
        needed_for: start,
    }
}

pub(in crate::read_ahead) fn one_record() -> Request<u64> {
    Request::new(stored(1, 0, 64 * KIB, 64 * KIB))
}

/// Start, end and number of records of each request.
fn planned(chunks: Vec<Stored<u64>>) -> Vec<(u64, u64, usize)> {
    let requests = requests(chunks);
    requests
        .map(|it| (it.start, it.end, it.records.len()))
        .collect()
}

type Case = (&'static str, Vec<Stored<u64>>, Vec<(u64, u64, usize)>);

fn check(cases: impl IntoIterator<Item = Case>) {
    for (case, chunks, expected) in cases {
        let mut found = planned(chunks);
        // The order of records at the same offset is of no importance.
        found.sort_unstable();
        assert_eq!(found, expected, "{case}");
    }
}

#[test]
fn requests_keep_their_limits() {
    let len = 64 * KIB;
    let pair = |second: u64| vec![stored(1, 0, len, len), stored(1, second, len, len)];
    let decoded = |last: u64| {
        let mut chunks: Vec<_> = (0..3).map(|at| stored(1, at * len, len, 4 * MIB)).collect();
        chunks.push(stored(1, 3 * len, len, last));
        chunks
    };
    // The gaps are below the limit, so that only the span decides.
    let span = |end: u64| {
        let starts = [0, MIB, 2 * MIB, 3 * MIB, end - len];
        starts.map(|start| stored(1, start, len, len)).to_vec()
    };
    let cases = [
        (
            "gap at the limit",
            pair(len + MIB),
            vec![(0, 2 * len + MIB, 2)],
        ),
        (
            "gap above the limit",
            pair(len + MIB + 1),
            vec![(0, len, 1), (len + MIB + 1, 2 * len + MIB + 1, 1)],
        ),
        ("span at the limit", span(4 * MIB), vec![(0, 4 * MIB, 5)]),
        (
            "span above the limit",
            span(4 * MIB + 1),
            vec![(0, 3 * MIB + len, 4), (4 * MIB + 1 - len, 4 * MIB + 1, 1)],
        ),
        (
            "decoded at the limit",
            decoded(4 * MIB),
            vec![(0, 4 * len, 4)],
        ),
        (
            "decoded above the limit",
            decoded(4 * MIB + 1),
            vec![(0, 3 * len, 3), (3 * len, 4 * len, 1)],
        ),
    ];
    check(cases);
}

#[test]
fn records_that_fit_nowhere_are_read_alone() {
    let len = 64 * KIB;
    let large = 4 * MIB + HEADER;
    let cases = [
        (
            "record above the limit",
            vec![
                stored(1, 0, len, len),
                stored(1, len, large, 4 * MIB),
                stored(1, len + large, len, len),
            ],
            vec![
                (0, len, 1),
                (len, len + large, 1),
                (len + large, 2 * len + large, 1),
            ],
        ),
        (
            "overlap",
            vec![stored(1, 0, len, len), stored(1, len - 1, len, len)],
            vec![(0, len, 1), (len - 1, 2 * len - 1, 1)],
        ),
        (
            "same start, but not the same record",
            vec![stored(1, 0, len, len), stored(1, 0, len + 8, len)],
            vec![(0, len, 1), (0, len + 8, 1)],
        ),
    ];
    check(cases);
}

#[test]
fn packs_are_separate_and_repeated_records_are_joined() {
    let len = 64 * KIB;
    let at = |pack, slot: u64| stored(pack, slot * len, len, len);
    let mut repeated = at(1, 1);
    repeated.needed_for = 7;

    let requests = requests(vec![at(1, 0), repeated, at(1, 1), at(2, 0)]).collect::<Vec<_>>();

    let packs: Vec<_> = requests.iter().map(|it| it.pack.as_bytes()[0]).collect();
    assert_eq!(packs, [1, 2]);
    let [first, second] = &requests[0].records[..] else {
        panic!("{requests:?}");
    };
    assert_eq!((first.entry.offset, first.needed_for.len()), (0, 1));
    assert_eq!(second.needed_for, [7, len]);
    // Read once and decoded once.
    assert_eq!(requests[0].memory(), 4 * len);
    assert!(super::requests::<u64>(vec![]).next().is_none());
}
