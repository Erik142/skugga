//! Each field of each layout with its valid values.

use skugga_format::header::HEADER_LEN;

use super::common::fixture::gpt_builder::put;
use super::edit::{SECTION, section};
use super::manifest_fields;
use super::pack_fields::{blob_record, directory_entry, pack_footer};
use super::probe::{Field, Layout, Place, Probe};
use super::samples::Sample;
use super::values::Valid;

/// In the order of format.md.
pub fn layouts() -> Vec<Layout> {
    let mut layouts = vec![
        file_header(),
        trailer(),
        section_header(),
        config(),
        blob_record(),
        directory_entry(),
        pack_footer(),
        index_prefix(),
        listed_pack(),
    ];
    layouts.extend(manifest_fields::layouts());
    layouts.extend([region_map(), tombstone()]);
    layouts
}

/// The ids of a file in the repository, and those of its config, which are equal.
fn repository_ids(config: &Place, others: &[Place]) -> Vec<Probe> {
    let mut ids: Vec<_> = others.iter().map(|it| it.is(Valid::Current)).collect();
    ids.push(config.is(Valid::Any).by_bytes(|content, value| {
        put(content, 16, value);
        put(content, 32, value);
    }));
    ids
}

const MAGICS: &str =
    "By file type: `SKUGCONF`, `SKUGPACK`, `SKUGINDX`, `SKUGMANI`, `SKUGTOMB` [H1]";
const REPOSITORY_ID: &str = "That of `repo.cfg` [H4]; any in `repo.cfg` itself";
const OBJECT_ID: &str = "That of the file name; in `repo.cfg` the repository id [H5]";
const MAJOR: &str = "1; with any other the file is unsupported [H2]";
const MINOR: &str = "Any; this version writes 0 (section 10)";
const SUITE: &str = "0 = none; with any other the file is unsupported [H6]";
const INCOMPATIBLE: &str = "0; with any unknown bit the file is unsupported [H7]";
const COMPATIBLE: &str = "Any; unknown bits are ignored";

fn file_header() -> Layout {
    let config = Place::of(Sample::Config, 0);
    let others = [Sample::Pack, Sample::Index, Sample::Disk, Sample::Tombstone];
    let others = others.map(|sample| Place::of(sample, 0));
    let all = [std::slice::from_ref(&config), &others[..]].concat();
    // Everything that is not valid is unsupported.
    let only = |valid: u64| {
        let probes = all
            .iter()
            .map(|it| it.one_of(&[valid]).unsupported(Valid::Any));
        probes.collect::<Vec<_>>()
    };
    let ids = repository_ids(&config, &others);
    let len = Valid::OneOf(vec![64]);
    Layout {
        name: "File header",
        fields: vec![
            Field::current((0, 8), "Magic", MAGICS, &all),
            Field::new((8, 2), "Major version", MAJOR, only(1)),
            Field::same((10, 2), "Minor version", MINOR, (&all, Valid::Any)),
            Field::same((12, 4), "Header length", "64 [H3]", (&all, len)),
            Field::new((16, 16), "Repository id, random", REPOSITORY_ID, ids),
            Field::current((32, 16), "Object id", OBJECT_ID, &all),
            Field::new((48, 2), "Crypto suite", SUITE, only(0)),
            Field::reserved((50, 2), &all),
            Field::new((52, 4), "Incompatible feature flags", INCOMPATIBLE, only(0)),
            Field::same(
                (56, 4),
                "Compatible feature flags",
                COMPATIBLE,
                (&all, Valid::Any),
            ),
            Field::reserved((60, 4), &all),
        ],
    }
}

fn trailer() -> Layout {
    let samples = [
        Sample::Config,
        Sample::Index,
        Sample::Disk,
        Sample::Tombstone,
    ];
    let places = samples.map(|sample| Place::in_file(sample, 40));
    let hash = "BLAKE3 of all preceding bytes of the file [T1]";
    Layout {
        name: "Trailer",
        fields: vec![
            Field::current((0, 32), "Hash", hash, &places),
            Field::current((32, 8), "End marker", "`SKUGEND1` [T2]", &places),
        ],
    }
}

/// A known section, and an unknown one behind it that has no body.
fn section_header() -> Layout {
    let config = Sample::Config.content();
    let known = Place::new(Sample::Config, config.clone(), HEADER_LEN);
    let unknown = |critical| {
        let bytes = [&config[..], &section(7000, critical, &[])].concat();
        Place::new(Sample::Config, bytes, config.len())
    };
    let (optional, critical) = (unknown(false), unknown(true));
    let places = [known.clone(), optional.clone()];
    let tag = vec![
        optional.is(Valid::AllBut(100)),
        critical.one_of(&[]).unsupported(Valid::AllBut(100)),
    ];
    let flags = vec![
        known.one_of(&[1]),
        optional.one_of(&[0]).unsupported(Valid::OneOf(vec![1])),
    ];
    let tag_text = "Any, but an unknown one only in a section that is not critical [S1]";
    let len = "That of the body, which ends inside the payload";
    Layout {
        name: "Section header",
        fields: vec![
            Field::new((0, 2), "Tag", tag_text, tag),
            Field::new(
                (2, 2),
                "Flags",
                "Bit 0 = critical; the others are reserved",
                flags,
            ),
            Field::reserved((4, 4), &places),
            Field::current((8, 8), "Body length", len, &places),
        ],
    }
}

fn config() -> Layout {
    let place = Place::of(Sample::Config, HEADER_LEN + SECTION);
    let places = std::slice::from_ref(&place);
    let choice = || vec![place.one_of(&[1]).unsupported(Valid::OneOf(vec![2]))];
    let chunking = "1 = fixed; 2 is reserved for content-defined";
    let id_kind = "1 = BLAKE3 with context; 2 is reserved for keyed BLAKE3";
    let target = Valid::range(0, 1 << 30);
    Layout {
        name: "Config section",
        fields: vec![
            Field::new((0, 1), "Chunking", chunking, choice()),
            Field::same(
                (1, 1),
                "log2 of the chunk size",
                "16 to 22 [K2]",
                (places, Valid::range(16, 22)),
            ),
            Field::new((2, 1), "Id kind", id_kind, choice()),
            Field::reserved((3, 1), places),
            Field::same(
                (4, 4),
                "Chunks per region",
                "1024 [K3]",
                (places, Valid::OneOf(vec![1024])),
            ),
            Field::any((8, 8), "Creation time, Unix seconds", places),
            Field::same(
                (16, 4),
                "Target pack size in bytes",
                "0 to 1 GiB [K4]",
                (places, target),
            ),
            Field::reserved((20, 4), places),
        ],
    }
}

fn index_prefix() -> Layout {
    let places = [Place::of(Sample::Index, HEADER_LEN)];
    Layout {
        name: "Index prefix",
        fields: vec![
            Field::current((0, 4), "Pack count", "As many as are listed", &places),
            Field::current(
                (4, 4),
                "Superseded-index count",
                "As many as follow",
                &places,
            ),
        ],
    }
}

/// The first pack has two entries and the second one none.
fn listed_pack() -> Layout {
    let first = HEADER_LEN + 8 + 2 * 16;
    let places = [first, first + 32 + 2 * 48].map(|start| Place::of(Sample::Index, start));
    let id = "Any, but each only once [X3]";
    let len = "That of a pack with these entries [X4]";
    Layout {
        name: "Listed pack",
        fields: vec![
            Field::same((0, 16), "Pack id", id, (&places, Valid::Any)),
            Field::current((16, 8), "File length", len, &places),
            Field::current((24, 4), "Entry count", "As many as follow", &places),
            Field::reserved((28, 4), &places),
        ],
    }
}

fn region_map() -> Layout {
    let places = [Sample::Map, Sample::FullMap, Sample::WholeRegion];
    let places = places.map(|sample| Place::of(sample, 0));
    let count = "That of the region, 1 to 1024 [A2]";
    let bitmap = "ceil(number of allocation units in the region / 8) [A4]";
    Layout {
        name: "Region map prefix",
        fields: vec![
            Field::current((0, 4), "Magic", "`MAPR` [A1]", &places),
            Field::current((4, 4), "Chunk count n", count, &places),
            Field::current(
                (8, 4),
                "Allocation unit",
                "That of the stream [A3]",
                &places,
            ),
            Field::current((12, 4), "Bitmap length", bitmap, &places),
        ],
    }
}

fn tombstone() -> Layout {
    let places = [Place::of(Sample::Tombstone, HEADER_LEN)];
    Layout {
        name: "Tombstone prefix",
        fields: vec![
            Field::current((0, 4), "Pack count", "As many as follow", &places),
            Field::reserved((4, 4), &places),
        ],
    }
}
