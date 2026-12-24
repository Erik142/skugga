//! Rules that span fields. A writer cannot create, and a reader does not accept, what breaks them.

use super::*;

const DISK_LEN: u64 = 1 << 30;

type Change = fn(&mut ManifestContent);

fn changed(change: Change) -> ManifestContent {
    let mut content = content();
    change(&mut content);
    content
}

/// Each row must be refused by the constructor and, once encoded anyway, by the parser.
fn assert_all_refused(rows: &[(&str, Change)]) {
    for &(name, change) in rows {
        let content = changed(change);
        let result = new(content.clone());
        assert!(
            matches!(result, Err(FormatError::InvalidArgument { .. })),
            "{name}: {result:?}"
        );
        // As a faulty or hostile writer would encode it.
        let header = FileHeader::new(REPOSITORY, BACKUP);
        assert_corrupt(name, parse(&Manifest { header, content }.encode()));
    }
}

fn assert_all_accepted(rows: &[(&str, Change)]) {
    for &(name, change) in rows {
        let manifest = new(changed(change)).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(parse(&manifest.encode()), Ok(manifest), "{name}");
    }
}

fn set_extent(content: &mut ManifestContent, offset: u64, len: usize) {
    content.raw_extents[0].offset = offset;
    content.raw_extents[0].bytes = vec![0; len];
}

fn omit(content: &mut ManifestContent, offset: u64, len: u64) {
    let reason = OmitReason::PageFile;
    content.omitted[0].ranges.push(OmittedRange {
        offset,
        len,
        reason,
    });
}

/// Replaces the streams by one of `len` bytes on a disk with room for it.
fn set_only_stream(content: &mut ManifestContent, len: u64) {
    content.disk.total_sectors = 100 * TIB / 512;
    content.streams = vec![stream(1, 2048, len)];
    with_tables(content, 0);
}

/// Replaces the streams by `count` small ones.
fn set_stream_count(content: &mut ManifestContent, count: u32) {
    content.omitted.clear();
    content.streams = (0..count)
        .map(|index| stream(index, 2048 + u64::from(index) * 8, 4096))
        .collect();
    with_tables(content, 0);
}

fn make_volume(content: &mut ManifestContent) {
    content.info.source = SourceKind::Volume;
    content.disk.partition_style = PartitionStyle::None;
    content.raw_extents.clear();
    content
        .streams
        .iter_mut()
        .for_each(|s| s.partition_number = 0);
}

fn make_image(content: &mut ManifestContent) {
    content.info.source = SourceKind::ImageFile;
    content
        .streams
        .iter_mut()
        .for_each(|s| s.consistency = Consistency::UnchangedFile);
}

#[test]
fn sizes_and_positions_on_the_disk_are_checked() {
    assert_all_refused(&[
        ("sector size 0", |c| c.disk.logical_sector_size = 0),
        ("sector size 1024", |c| c.disk.logical_sector_size = 1024),
        ("disk size overflow", |c| c.disk.total_sectors = u64::MAX),
        ("disk ends inside a stream", |c| {
            c.disk.total_sectors = 4096 + 257 * 2048 - 1
        }),
        ("stream start overflow", |c| {
            c.streams[1].first_lba = u64::MAX / 512 + 1
        }),
        ("stream end overflow", |c| {
            c.streams[1].first_lba = u64::MAX / 512
        }),
        ("length no multiple of 512", |c| c.streams[1].len -= 1),
        ("length no multiple of 4096", |c| {
            c.disk.logical_sector_size = 4096;
            c.streams[0].len -= 512;
        }),
        ("extent after the disk end", |c| {
            set_extent(c, DISK_LEN - 2, 3)
        }),
        ("extent overflow", |c| set_extent(c, u64::MAX, 1)),
    ]);
    assert_all_accepted(&[
        // A disk with a partition table ends with its backup table, a volume with its stream.
        ("volume ends with a stream", |c| {
            make_volume(c);
            c.disk.total_sectors = 4096 + 257 * 2048
        }),
        ("disk with just room for the backup table", |c| {
            c.disk.total_sectors = 4096 + 257 * 2048 + 2;
            with_tables(c, 0);
        }),
        // 8184 entries fill the primary table to 1 MiB; the backup ends with the disk.
        ("table of 1 MiB", |c| with_tables(c, 8184)),
    ]);
}

#[test]
fn overlap_is_found_in_any_stream_order() {
    // Partition numbers need not follow the disk order.
    assert_all_accepted(&[("adjacent", |c| {
        c.streams = vec![stream(0, 4096, MIB), stream(1, 2048, MIB)];
        c.omitted.clear();
        with_tables(c, 0);
    })]);
    assert_all_refused(&[
        ("one sector shared", |c| c.streams[1].first_lba -= 1),
        ("one sector shared, descending", |c| {
            c.streams = vec![stream(0, 4096, MIB), stream(1, 2049, MIB)];
        }),
    ]);
}

#[test]
fn region_count_follows_length_and_content() {
    assert_all_refused(&[
        ("one map id too few", |c| c.streams[1].map_ids.truncate(1)),
        ("one map id too many", |c| {
            c.streams[0].map_ids.push(BlobId::from_bytes([0; 32]));
        }),
        ("map id but not stored", |c| {
            c.streams[0].content = StreamContent::NotStored;
            c.streams[0].consistency = Consistency::NotApplicable;
        }),
    ]);
    assert_all_accepted(&[("not stored", |c| {
        c.streams[0].content = StreamContent::NotStored;
        c.streams[0].consistency = Consistency::NotApplicable;
        c.streams[0].map_ids.clear();
    })]);
}

#[test]
fn stream_that_is_not_stored_has_no_consistency() {
    fn omit_first(c: &mut ManifestContent, consistency: Consistency) {
        c.streams[0].content = StreamContent::NotStored;
        c.streams[0].consistency = consistency;
        c.streams[0].map_ids.clear();
    }
    assert_all_refused(&[
        ("snapshot", |c| omit_first(c, Consistency::Vss)),
        ("locked", |c| omit_first(c, Consistency::Locked)),
        ("read twice", |c| omit_first(c, Consistency::StableRead)),
        ("volume", |c| {
            make_volume(c);
            omit_first(c, Consistency::Locked);
        }),
        ("image", |c| {
            make_image(c);
            omit_first(c, Consistency::UnchangedFile);
        }),
    ]);
}

#[test]
fn source_kind_decides_about_partitions() {
    assert_all_refused(&[
        ("disk without partition style", |c| {
            c.disk.partition_style = PartitionStyle::None
        }),
        ("disk with partition number 0", |c| {
            c.streams[0].partition_number = 0
        }),
        ("volume with GPT", |c| {
            make_volume(c);
            c.disk.partition_style = PartitionStyle::Gpt;
        }),
        ("volume with a partition number", |c| {
            make_volume(c);
            c.streams[1].partition_number = 1;
        }),
    ]);
    assert_all_accepted(&[("volume", make_volume)]);
}

/// Without extents, only the partition style rule can refuse these.
#[test]
fn disk_and_image_need_a_partition_style() {
    assert_all_refused(&[
        ("disk without partition style or extents", |c| {
            c.disk.partition_style = PartitionStyle::None;
            c.raw_extents.clear();
        }),
        ("image without partition style or extents", |c| {
            make_image(c);
            c.disk.partition_style = PartitionStyle::None;
            c.raw_extents.clear();
        }),
    ]);
}

#[test]
fn image_file_has_gpt_and_its_own_consistency() {
    assert_all_refused(&[
        ("image without partition style", |c| {
            make_image(c);
            c.disk.partition_style = PartitionStyle::None;
        }),
        ("image with partition number 0", |c| {
            make_image(c);
            c.streams[0].partition_number = 0;
        }),
        ("one stream without consistency", |c| {
            make_image(c);
            c.streams[1].consistency = Consistency::NotApplicable;
        }),
        ("one stream from a snapshot", |c| {
            make_image(c);
            c.streams[1].consistency = Consistency::Vss;
        }),
        ("one stream locked", |c| {
            make_image(c);
            c.streams[1].consistency = Consistency::Locked;
        }),
        ("one stream read twice", |c| {
            make_image(c);
            c.streams[1].consistency = Consistency::StableRead;
        }),
        ("disk with one stream of an image", |c| {
            c.streams[1].consistency = Consistency::UnchangedFile;
        }),
    ]);
    assert_all_accepted(&[
        ("image", make_image),
        ("image with a stream that is not stored", |c| {
            make_image(c);
            c.streams[0].content = StreamContent::NotStored;
            c.streams[0].consistency = Consistency::NotApplicable;
            c.streams[0].map_ids.clear();
        }),
    ]);
}

#[test]
fn limits_are_inclusive() {
    assert_all_refused(&[
        ("stream above 64 TiB", |c| {
            set_only_stream(c, 64 * TIB + 512)
        }),
        ("no streams", |c| set_stream_count(c, 0)),
        ("129 streams", |c| set_stream_count(c, 129)),
        ("three extents", |c| {
            c.raw_extents = vec![c.raw_extents[0].clone(); 3]
        }),
        ("extent above 1 MiB", |c| set_extent(c, 0, (1 << 20) + 1)),
        ("tool version above 1 KiB", |c| {
            c.info.tool_version = "x".repeat(1025)
        }),
        ("host above 1 KiB", |c| c.info.host = "x".repeat(1025)),
        ("label above 1 KiB", |c| c.info.label = "x".repeat(1025)),
    ]);
    assert_all_accepted(&[
        ("stream of 64 TiB", |c| set_only_stream(c, 64 * TIB)),
        // A partition cannot be empty.
        ("empty stream of a volume", |c| {
            c.omitted.clear();
            set_only_stream(c, 0);
            make_volume(c);
        }),
        ("128 streams", |c| set_stream_count(c, 128)),
        ("two extents", |c| assert_eq!(c.raw_extents.len(), 2)),
        ("strings of 1 KiB", |c| c.info.label = "x".repeat(1024)),
        ("no optional parts", |c| {
            make_volume(c);
            c.omitted.clear();
            c.statistics = None;
        }),
    ]);
}

#[test]
fn stream_indexes_ascend_and_omitted_ranges_refer_to_them() {
    assert_all_refused(&[
        ("repeated stream index", |c| c.streams[0].index = 1),
        ("descending stream index", |c| c.streams[0].index = 2),
        ("unknown stream", |c| c.omitted[0].stream_index = 2),
        ("omitted ranges repeated", |c| {
            c.omitted.push(c.omitted[0].clone())
        }),
        ("omitted ranges descending", |c| {
            let ranges = vec![];
            c.omitted.push(OmittedRanges {
                stream_index: 0,
                ranges,
            });
        }),
        ("range after the stream end", |c| omit(c, 257 * MIB - 1, 2)),
        ("range overflow", |c| omit(c, u64::MAX, 2)),
    ]);
    assert_all_accepted(&[("range at the stream end", |c| omit(c, 257 * MIB - 1, 1))]);
}

#[test]
fn manifest_above_the_size_limit_cannot_be_created() {
    // Two lists of 24-byte entries that fill the limit without the rest of the file.
    let content = changed(|c| {
        let ranges = vec![c.omitted[0].ranges[0]; MAX_MANIFEST_LEN / 48];
        c.omitted = [0, 1]
            .map(|stream_index| OmittedRanges {
                stream_index,
                ranges: ranges.clone(),
            })
            .to_vec();
    });
    let detail = "manifest is larger than the limit";
    assert_eq!(new(content), Err(FormatError::InvalidArgument { detail }));
}
