# skugga repository format, version 1.0

Status: approved. The format is **experimental until the end of milestone 3**; until then it may change without migration. After that, the rules in section 10 apply.

Conventions: integers are unsigned little-endian. Offsets and sizes are bytes unless stated. `id` is 32 bytes. GUIDs are stored in their on-disk GPT byte order. Text is UTF-8 without a terminator, and other bytes are rejected [C1]. "Reserved" fields and padding are written as zero and must be zero on read [C2]. "Reject" means a typed error for that object [-].

- For a field whose values are listed, a value that is not listed is rejected [C3]. One that the list names as reserved is refused as unsupported, because a later version may write it [C4].
- A file, section or list that ends before its layout does is rejected [C5], and so is one that goes on after it [C6].

**Rule ids.** A rule that makes a file invalid has an id in brackets, such as `[C1]`, and holds for writers and readers. The test `rules_and_tests_match` breaks each of them in a valid file, and `every_field_has_defined_values` tries the values of each field. The mark [-] is for a sentence or table row with "reject", "refuse" or "must" that is not about the content of a file. Tables with a column "Valid" list every byte of a layout, and "any" there means that no value is invalid.

## 1. Layout

```
repo.cfg                          written last at creation; without it this is not a repository
packs/<hh>/<32 hex>.pack          hh = first two hex digits of the object id
index/<32 hex>.idx
manifests/<32 hex>.man            one per backup; its presence is the commit
tombstones/<32 hex>.tomb          used by prune (M2)
locks/writer  locks/readers       used only for OS locks (section 13)
keys/                             reserved for encryption
tmp/                              unpublished files; ignored by readers
```

File names are lowercase hex of the random 128-bit object id. Readers accept only names matching these patterns, and never use a path taken from file content.

## 2. Design choices

| Choice | Reason |
|---|---|
| **Fixed-size chunks**, aligned to the start of the partition; default 256 KiB, 64 KiB to 4 MiB per repository | Content-defined chunking helps when bytes are *inserted* and later data shifts. On a volume, clusters are overwritten in place and never shift. Fixed chunks also give direct positional lookup, parallel hashing and a simpler parser. Cost: a file moved by defragmentation is stored again unless its new position has the same alignment |
| 256 KiB default | Smaller finds finer changes, larger shrinks the index. Per TiB of unique data: 64 KiB = 16.8 M chunks, 256 KiB = 4.2 M, 1 MiB = 1.0 M. Measured in M2, see below |
| **BLAKE3-256** | Fast on all cores, 128-bit collision resistance (256-bit output), and has a keyed mode for encryption later |
| **zstd level 3**, or stored raw if that is not smaller | Good ratio at high speed. The level is a writer choice, not part of the format |
| Manifest points to **map blobs** | A flat list of ids would cost 128 MiB per backup per TiB. Splitting it into content-addressed regions keeps each manifest complete while unchanged regions are stored once. No backup depends on another backup |

### Chunk size measurement (M2)

**Synthetic figures.** They only compare the chunk sizes with each other and predict nothing about a real volume. The measurement is to be repeated on a real volume in M3, before the format freezes.

The image is a GPT disk with 512-byte sectors and one 4 GiB partition of an unknown type, so all of it is stored. The partition is filled with pieces of 4 KiB to just under 4 MiB (multiples of 4 KiB; each of the ten ranges from one power of two to the next is equally likely). By number of pieces, 30 % are zeros, 30 % words from a list of 16, 30 % random bytes and 10 % copies of earlier content from a random 4 KiB position. Then 1 % of the 4 KiB blocks, chosen at random over the whole partition, are overwritten with random bytes (10,485 blocks, 41 MiB), and the image is backed up again. Random numbers come from fixed seeds. The program is `crates/skugga-engine/examples/chunk_sizes.rs`:

```
cargo run --release --locked -p skugga-engine --example chunk_sizes
```

| Chunk size | Run | New data chunks | Index bytes added | Stored bytes added (packs) | Run time |
|---|---|---|---|---|---|
| 64 KiB | first | 45,512 | 2,188,592 | 1,710,926,936 (1,632 MiB) | 2.4 to 3.1 s |
| 256 KiB | first | 12,154 | 585,104 | 1,709,518,056 (1,630 MiB) | 2.4 to 2.7 s |
| 1 MiB | first | 3,483 | 168,320 | 1,707,006,152 (1,628 MiB) | 1.5 to 2.6 s |
| 64 KiB | after 1 % changes | 9,721 | 469,952 | 284,712,568 (272 MiB) | 0.9 to 1.2 s |
| 256 KiB | after 1 % changes | 7,751 | 373,344 | 845,909,880 (807 MiB) | 1.1 to 1.5 s |
| 1 MiB | after 1 % changes | 3,790 | 182,992 | 1,614,514,600 (1,540 MiB) | 1.4 to 1.9 s |

Run times are the range of three runs of the program on an Apple M1 Max (10 workers, 32 GiB, macOS 27.2.1, internal SSD), from opening the image to the end of the commit. The image had just been written, so it was most likely read from the page cache: the times leave out the cost of reading a disk.

- In the first run the chunk size changes the stored bytes by less than 0.3 %, and the index by a factor of 13.
- After the changes, 64 KiB adds about a third of what 256 KiB adds, and 1 MiB nearly twice as much. Changes scattered evenly are hard on large chunks; changes that lie close together would narrow the difference.

## 3. Common file header (64 bytes)

Starts every file except lock files.

**File header (64 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 8 | Magic | By file type: `SKUGCONF`, `SKUGPACK`, `SKUGINDX`, `SKUGMANI`, `SKUGTOMB` [H1] |
| 8 | 2 | Major version | 1; with any other the file is unsupported [H2] |
| 10 | 2 | Minor version | Any; this version writes 0 (section 10) |
| 12 | 4 | Header length | 64 [H3] |
| 16 | 16 | Repository id, random | That of `repo.cfg` [H4]; any in `repo.cfg` itself |
| 32 | 16 | Object id | That of the file name; in `repo.cfg` the repository id [H5] |
| 48 | 2 | Crypto suite | 0 = none; with any other the file is unsupported [H6] |
| 50 | 2 | Reserved | 0 |
| 52 | 4 | Incompatible feature flags | 0; with any unknown bit the file is unsupported [H7] |
| 56 | 4 | Compatible feature flags | Any; unknown bits are ignored |
| 60 | 4 | Reserved | 0 |

**Trailer (40 bytes)**, ends config, index, manifest and tombstone files. A reader verifies it before interpreting the payload.

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 32 | Hash | BLAKE3 of all preceding bytes of the file [T1] |
| 32 | 8 | End marker | `SKUGEND1` [T2] |

If a file ends with `SKUGEND1` and the hash does not match, it is damaged, whatever its header says: a flipped bit in the version, suite or flags must not pass for a newer format [T1], nor one in the repository id for a file of another repository. Only an intact file with another repository id belongs to another repository. A later format that hashes differently therefore needs another end marker.

The same holds for packs, which have no trailer: if a pack ends with `SKUGPKE1` and its footer does not fit the file, or the footer hash does not match, it is damaged, whatever its header says. A later format with another footer therefore needs another end marker.

## 4. Sections (config and manifest payload)

**Section header (16 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 2 | Tag | Any, but an unknown one only in a section that is not critical [S1] |
| 2 | 2 | Flags | Bit 0 = critical; the others are reserved |
| 4 | 4 | Reserved | 0 |
| 8 | 8 | Body length | That of the body, which ends inside the payload |

The body follows, then zero padding to a multiple of 8.

A file with an unknown critical section is unsupported. Other unknown sections are skipped. A non-repeatable section appearing twice is rejected [S2].

Known sections are written in the order of the table that defines them (section 8 for the manifest), and repeated ones by ascending stream index where they have one. Any other order is rejected [S3], as is a known section whose critical flag differs from the table [S4]. Unknown sections may appear anywhere. A parser keeps the minor version and the compatible flags it read. Therefore a file without unknown sections re-encodes to identical bytes.

**Config section (24 bytes)**, tag 100, critical, exactly once [K1].

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 1 | Chunking | 1 = fixed; 2 is reserved for content-defined |
| 1 | 1 | log2 of the chunk size | 16 to 22 [K2] |
| 2 | 1 | Id kind | 1 = BLAKE3 with context; 2 is reserved for keyed BLAKE3 |
| 3 | 1 | Reserved | 0 |
| 4 | 4 | Chunks per region | 1024 [K3] |
| 8 | 8 | Creation time, Unix seconds | Any |
| 16 | 4 | Target pack size in bytes | 0 to 1 GiB [K4] |
| 20 | 4 | Reserved | 0 |

The default target pack size is 64 MiB. A writer closes a pack once its length reaches it, so 0 gives one blob per pack.

## 5. Blob identity

`id = BLAKE3 derive_key(context, uncompressed bytes)`, context by blob type:

| Type | Context string |
|---|---|
| 1 data | `skugga format v1 data chunk` |
| 2 map | `skugga format v1 region map` |

Separate contexts mean disk content can never be mistaken for metadata. The id covers uncompressed bytes, so changing compression does not affect deduplication.

## 6. Pack file

Header (64) · blob records · directory · footer (64). Written front to back in one pass.

**Blob record**: 48-byte header, stored bytes, zero padding to a multiple of 8.

**Blob record header (48 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Magic | `BLOB` [B1] |
| 4 | 1 | Type | 1 data, 2 map |
| 5 | 1 | Encoding | 0 raw, 1 zstd |
| 6 | 2 | Reserved | 0 |
| 8 | 4 | Raw length | 1 to the chunk size for data, 1 to 2 MiB for a map [B2] |
| 12 | 4 | Stored length | 1 to the raw length, and equal to it if the encoding is raw [B3] |
| 16 | 32 | Id | That of the uncompressed bytes (section 5) [B4] |

The fields of a record equal those of its directory entry [B5]. With encoding 1 the stored bytes are exactly one zstd frame [B6], which gives as many bytes as the raw length says [B7].

**Directory entry (48 bytes)**, in record order:

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 32 | Id | That of the record |
| 32 | 4 | Offset of the blob record | 64 for the first, and the end of the record before it for each other [P1] |
| 36 | 4 | Stored length | That of the record |
| 40 | 4 | Raw length | That of the record |
| 44 | 1 | Type | That of the record |
| 45 | 1 | Encoding | That of the record |
| 46 | 2 | Reserved | 0 |

Records are contiguous: the first starts at offset 64, each next one directly after the padding of the one before it, and the directory directly after the last [P2]. A gap or an overlap is rejected [P1]. An id may appear in more than one entry, also within one pack; each entry is a copy (section 7).

**Pack footer (64 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 8 | Directory offset | Total file length - 64 - 48 x entry count [P3] |
| 8 | 4 | Directory entry count | 0 to 2^20 [P4], as many as there are |
| 12 | 4 | Reserved | 0 |
| 16 | 8 | Total file length | That of the file [P5], at most 1 GiB [P6] |
| 24 | 32 | Hash | BLAKE3 of file header, directory and footer bytes 0 to 23 [P7] |
| 56 | 8 | End marker | `SKUGPKE1` [P8] |

Nothing in a pack changes with a minor version (section 10).

The index can be rebuilt from pack footers alone. If a footer is damaged, records can still be found by walking blob headers; no `skugga` command does this yet.

## 7. Index file

Header (64) · payload · trailer (40).

**Index prefix (8 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Pack count | As many as are listed |
| 4 | 4 | Superseded-index count | As many as follow |

The object ids of the superseded indexes follow, 16 bytes each, then the packs: for each one the next table, followed by its directory entries (section 6), which follow the rules of a pack.

**Listed pack (32 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 16 | Pack id | Any, but each only once [X3] |
| 16 | 8 | File length | That of a pack with these entries [X4] |
| 24 | 4 | Entry count | As many as follow |
| 28 | 4 | Reserved | 0 |

An index that supersedes itself [X1], or that lists a superseded index [X2] or a pack [X3] twice, is rejected.

**Supersession.** An index file is ignored if any readable index file of the repository names it as superseded: its packs are not used. Its own list of superseded indexes still counts, so an ignored index does not bring back the ones it replaced.

**Packs.** A writer lists only published packs. A listed pack may since have been deleted, because prune deletes packs before it publishes the index without them. Readers therefore tolerate a listed pack that is missing, or whose length differs from the listed one, and do not count its blobs as stored.

**Copies.** The same blob may be listed more than once, in several packs, in one pack or in several index files. All entries are copies; if one fails verification, readers try the others.

## 8. Manifest

Header (64; object id = backup id) · sections · trailer (40).

| Tag | Section | Critical | Count |
|---|---|---|---|
| 1 | Backup info | yes | 1 [M1] |
| 2 | Disk | yes | 1 [M2] |
| 3 | Raw extent | yes | One of each role [E1] |
| 4 | Stream | yes | 1 to 128 [M3], ascending by stream index [M4] |
| 5 | Omitted ranges | no | 0 to 1 per stream, ascending by stream index [O1] |
| 6 | Statistics | no | 0 to 1 |
| 7 | Failed writers | no | 0 to 1, only with source kind 1 [W1] |
| 8 | Unreadable ranges | yes | 0 to 1 per stream, ascending by stream index [U1] |

**Backup info (24 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 8 | Creation time, Unix seconds | Any |
| 8 | 1 | Source kind | 1 disk, 3 disk image file |
| 9 | 7 | Reserved | 0 |
| 16 | 2 | Length of the tool version | 0 to 1024 [I1] |
| 18 | 2 | Length of the host name | 0 to 1024 [I1] |
| 20 | 2 | Length of the label | 0 to 1024 [I1] |
| 22 | 2 | Reserved | 0 |

The three strings follow. A disk image file follows all rules of a disk.

Source kind 2 and partition style 0 are kept for the backup of a single volume, which a later minor version can define. In this version they are values that are not listed.

**Disk (48 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Logical sector size | 512 or 4096 [D1] |
| 4 | 4 | Physical sector size | A power of two, from the logical sector size to 1 MiB [D2] |
| 8 | 8 | Total sectors | Any with which the disk holds its tables and streams |
| 16 | 1 | Partition style | 1 GPT; 2 is reserved for MBR |
| 17 | 7 | Reserved | 0 |
| 24 | 16 | Disk GUID | That of the partition tables [V1] |
| 40 | 4 | Partition count | Number of used entries in the tables [V2] |
| 44 | 4 | Reserved | 0 |

If the physical sector size is unknown, as for image files, or not valid, a writer records the logical one.

**Raw extent (16 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 8 | Offset on the disk | 0 for role 1 [E2], the start of the entries for role 2 [E4] |
| 8 | 4 | Length | That of the bytes that follow, at most 1 MiB [E6] |
| 12 | 4 | Role | 1 = protective MBR, primary GPT header and entries; 2 = backup GPT |

The bytes follow. They are kept verbatim so that restore reproduces the original table. An extent consists of whole sectors and lies inside the disk [E7]. The primary starts with the first sector of the disk [E2] and ends with the sector that holds the end of the entries [E3]. The backup starts with its entries [E4] and ends with the sector of its header [E5]. The backup need not be at the end of the disk.

Together the extents are a valid GPT for the recorded disk size and sector size:

- The first sector is a protective MBR: its bytes 510 and 511 are 55 AA [G1], and at least one of its four entries, 16 bytes each from byte 446, has the type 0xEE in its byte 4 [G2]. Nothing else in it is checked.
- Each header has the signature `EFI PART` [G3], revision 1.0 [G4], a header length from 92 to the sector size [G5], the right checksum [G6], and its own position in its field for that, which is sector 1 for the primary one [G7]. An entry has 128 to 4096 bytes, a power of two [G8].
- The entries lie on the disk [G9]. Those of the primary table start behind the sector of its header [G10], and those of the backup end before the sector of its header [G11]. The checksum of the entries is right [G12].
- The backup header states the position that the primary header names for it [G13]. Both headers agree on the disk GUID, the usable range, and number, size and checksum of the entries [G14]. The backup header points to sector 1 [G15], and the backup table lies behind the primary one without overlapping it [G16].
- A partition does not end before it starts [G17], and lies inside the usable range [G18] and on the disk [G19]. Partitions overlap neither each other [G20] nor the tables [G21].

The streams are the partitions of these tables, so there are as many streams as used entries. Each stream has the number of a different used entry [V3] and its type [V4], GUID [V5], attributes [V6], name [V7], first LBA [V8] and length [V9].

**Stream (160 bytes)**, one per partition

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Stream index | Any, in ascending order |
| 4 | 4 | Partition number: position in the entry array, from 1 | That of the entry |
| 8 | 16 | Partition type GUID | That of the entry |
| 24 | 16 | Unique partition GUID | That of the entry |
| 40 | 8 | GPT attributes | Those of the entry |
| 48 | 8 | First LBA | That of the entry |
| 56 | 8 | Length in bytes | That of the entry |
| 64 | 4 | Allocation unit (cluster size) | A power of two, 512 to 2 MiB [R1], at least the logical sector size [R2]; 4096 if content is 3 [N1] |
| 68 | 1 | Content | 1 all sectors, 2 used units only, 3 not stored; 4 is reserved for BitLocker ciphertext |
| 69 | 1 | Consistency | With source kind 1: 1 VSS, 2 locked, 3 stable double read [Q1]. With source kind 3: 4 [Q2]. If content is 3: 0, for every source kind [Q3] |
| 70 | 1 | Source encryption | 0 none, 1 was BitLocker and is stored decrypted, 255 unknown; if content is 3: 0 for a Microsoft reserved partition, else 255 [N2] |
| 71 | 1 | File system | 0 unknown, 1 NTFS, 2 FAT; 0 if content is 3 [N3] |
| 72 | 72 | GPT partition name, UTF-16LE | That of the entry, also if it is not valid text |
| 144 | 8 | Volume serial number | Any; 0 if content is 3 [N4] |
| 152 | 4 | Region count R | ceil(length / (1024 x chunk size)); 0 if content is 3 [R3] |
| 156 | 4 | Reserved | 0 |

The ids of R map blobs follow, 32 bytes each, in order.

- Consistency 4 means that the size and the modification time of the image file did not change during the backup.
- A stream is at most 64 TiB long [R4], a multiple of the logical sector size [R5], and lies inside the disk [R6]. Streams do not overlap [R7].
- A Microsoft reserved partition has the type E3C9E316-0B5C-4DB8-817D-F92DF00215AE. What was known about a partition that is not stored is not recorded, also not if the user excluded it.

**Omitted ranges (8 bytes)**: used parts of a stream that were left out.

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Stream index | That of a stream [O2] with content 2 [O3] |
| 4 | 4 | Range count | As many as follow, also 0 |

**Omitted range (24 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 8 | Offset from the start of the stream | A multiple of the allocation unit [O4] |
| 8 | 8 | Length | Not 0 [O5]; the range ends at a multiple of the allocation unit or at the end of the stream [O4], and inside the stream [O6] |
| 16 | 4 | Reason | 1 page file, 2 hibernation, 3 swap file, 4 shadow storage |
| 20 | 4 | Reserved | 0 |

Ranges are ascending without overlap [O7]. The region maps have all units of an omitted range as unused [O8], which is checked where a map is read. A restore therefore needs nothing from this section.

**Statistics (32 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 8 | Used bytes | Any |
| 8 | 8 | New raw bytes | Any |
| 16 | 8 | New stored bytes | Any |
| 24 | 8 | Duration in ms | Any |

**Failed writers (8 bytes)**: applications (VSS writers) that failed during the snapshot of the disk, so that their files may be in the state of a power cut. Without a failure there is no section.

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Entry count n | 1 to 64 [W2], as many as follow |
| 4 | 4 | Number of writers that failed | n; greater than n only if n = 64 [W3] |

**Failed writer (24 bytes)**, one directly after the other

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 16 | Class id of the writer, a GUID | Any |
| 16 | 4 | Failure code (HRESULT) | Not 0 [W4] |
| 20 | 2 | Length m of the name in bytes | 0 to 1024 [W5] |
| 22 | 2 | Reserved | 0 |

The name follows, m bytes. Entries are ascending by class id (as bytes), then name (as bytes), then code (as a number) [W6]. Equal entries are allowed, because a writer can have several instances.

Rules for writers of the format, which readers do **not** check: a longer name is cut at the last whole character that fits, before the entries are sorted. If more than 64 failed, the first 64 in this order are recorded.

**Unreadable ranges (8 bytes)**: the parts of the source that could not be read. If everything was read, there is no section.

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Stream index | That of a stream [U2] with content 1 or 2 [U3] |
| 4 | 4 | Range count | At least 1 [U4], as many as follow |

**Unreadable range (16 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 8 | Offset from the start of the stream | A multiple of the logical sector size [U5] |
| 8 | 8 | Length | A multiple of the logical sector size [U5], not 0 [U6]; the range is inside the stream [U7] |

Ranges are ascending and neither overlap nor touch [U8], so that equal losses have one encoding.

Rules for writers, which readers do **not** check: all bytes of a range are stored as zeros. A range may be larger than what was unreadable, but holds only used units, which stay marked as used in the region map. A restore writes the stored bytes and tells the user what is missing.

The section is critical although a restore needs nothing from it: a program that skipped it would present a disk with holes as complete. No `skugga` command writes it yet.

## 9. Region map (blob type 2)

Describes up to 1024 consecutive chunks (256 MiB at the default size).

**Region map prefix (16 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Magic | `MAPR` [A1] |
| 4 | 4 | Chunk count n | That of the region, 1 to 1024 [A2] |
| 8 | 4 | Allocation unit | That of the stream [A3] |
| 12 | 4 | Bitmap length | ceil(number of allocation units in the region / 8) [A4] |

| Then | Size |
|---|---|
| Kinds | n bytes, zero-padded to a multiple of 8 |
| Ids | 32 x n |
| Used bitmap | one bit per allocation unit, least significant bit first, zero-padded to a multiple of 8. The bitmap length in the prefix does not count the padding |

| Kind | Meaning | Id | Restore |
|---|---|---|---|
| 0 unused | No used units | zero | Not written |
| 1 data | Stored blob | blob id | The whole chunk written |
| 2 zero | Used, all bytes zero | zero | The whole chunk reads as zeros |

A map has no version of its own; section 10 says how one from a newer version is judged.

Rules checked on read; a map or blob that breaks one is rejected, and so is a kind that is not listed [C3]:
- Kind 0 if and only if no bitmap bit covers the chunk [A5]. Unused trailing bitmap bits are zero [A6], and so is all padding.
- Kinds 0 and 2 have an id of zeros [A7].
- In a stream with content "all sectors", every unit is used [A8].
- The last chunk and last allocation unit may be short. The raw length of a data blob equals the length of its chunk [A9].
- Omitted ranges are unused (section 8).

Rules for writers, which readers do **not** check:
- Bytes in unused units are **replaced with zeros before hashing**. Deleted-file remnants therefore neither enter the repository nor cause false changes. A restore writes a data chunk as stored.
- A used chunk of only zeros is stored as kind 2, not as a data blob.
- The space after an NTFS volume's last whole cluster (backup boot sector) is marked used.

Writers that follow all rules give each region exactly one encoding, so that equal regions deduplicate.

**Tombstone file**: header · prefix · 16-byte pack ids · trailer.

**Tombstone prefix (8 bytes)**

| Off | Size | Field | Valid |
|---|---|---|---|
| 0 | 4 | Pack count | As many as follow |
| 4 | 4 | Reserved | 0 |

- A pack listed twice is rejected [Y1].
- A tombstone may list a pack that still has live blobs: writers do not reuse it, and prune empties it before deletion.
- A damaged tombstone is kept until bad packs are known again.

**Links.** All directories of a repository are real directories and all files regular files. Programs that list, publish or delete files refuse a link in place of a directory, because it can lead into another repository [-]. Only the path of the repository itself may be a link.

## 10. Compatibility rules

- Unknown **major** version or incompatible flag: refuse to open [H2] [H7]. Never guess.
- Higher **minor** version: readable. Writing is refused, so an old program cannot drop information [-]. For deleting, this applies to the version of every manifest, index and tombstone, not only of `repo.cfg`.
- If a manifest, index or tombstone has a newer **major** version, or cannot be read for another reason that makes it unsupported, nothing is deleted either: forget, prune and verify that retires damaged packs are refused [-].
- A newer minor version may add enum values and give meaning to reserved fields of a payload. If the trailer hash of a config, index, manifest or tombstone file is right, its minor version is higher than the reader's and its payload cannot be read, the reader reports it as unsupported, not as damaged.
- A region map has no version of its own. For each manifest that refers to it, it is judged by the minor version of that manifest: if its id is right but its own bytes break a rule that section 9 has for reading, it is unsupported if that version is higher than the reader's, and damaged otherwise. A data blob whose raw length is not that of its chunk is damage in either case. A writer gives a manifest at least the minor version that its maps need, which readers do **not** check. A minor version may change maps only so that older readers reject them [-], never so that they restore something else.
- Packs and directory entries never change with a minor version: no new blob type or encoding, and no use of a reserved field in a blob record, a directory entry or a pack footer. Such a change needs an incompatible flag, set in each pack concerned and in each index file that lists one. Reserved fields of the footer stay zero even then, unless the end marker changes too. A reader without that flag refuses the whole repository [H7], including older backups in it, because it cannot do without an index file.
- A version that adds a compatible flag, an optional section, an enum value or a use of a reserved field raises the minor version.
- New optional data uses a non-critical section or a compatible flag. Anything that changes how data must be restored uses a critical section, an incompatible flag or a new major version [-].
- Enum values not listed here are rejected [C3].
- After the freeze, golden repositories for each released version stay in the test suite and must remain readable [-].

## 11. Encryption reservation

Not implemented in version 1.0. Reserved so that it needs no redesign:

- Chosen at creation, for the whole repository; no in-place conversion.
- `crypto suite` in each file header names the AEAD. A random data key is stored wrapped under a passphrase-derived key in `keys/`, so changing the passphrase does not rewrite data.
- Id kind 2 uses keyed BLAKE3, because plain hashes would let an observer test whether known content is present.
- Nonce and tag are stored inside a blob's stored bytes, and the limit of section 12 on the stored length applies to the bytes without this overhead; index and manifest payloads are encrypted as a whole. Headers and sizes remain visible, so size patterns leak.

**Until then:** checksums detect accidental damage, not tampering. Someone with write access to the repository can forge a consistent backup, including the programs in it. **Write access to the repository therefore equals administrator rights on every machine that is restored from it.** Grant it accordingly.

This does not excuse effects *outside* the repository. That a manipulated repository makes the program write to other files, for example through links, exhaust memory or crash is in scope now, without encryption, and is treated as a defect.

## 12. Parser limits

Checked before allocating. All arithmetic on file values is checked; overflow means reject [L1].

| Item | Limit |
|---|---|
| `repo.cfg` | 64 KiB [L2] |
| Manifest | 64 MiB [L3] |
| Index file | 256 MiB (writers split) [L4] |
| Tombstone file | 16 MiB [L5] |
| Pack file | 1 GiB [P6], 2^20 blobs [P4] |
| Data blob, raw | Repository chunk size [B2] |
| Map blob, raw | 2 MiB [B2] |
| Stored length | At most the raw length; equal when encoding is raw [B3] |
| Zstd output | Bounded to the declared raw length; more or less is rejected [B7] |
| Sections per manifest | 512 [L6] |
| Streams | 128 [M3] |
| Raw extent | 1 MiB [E6] |
| Failed writers | 64 entries [W2] |
| Each string | 1 KiB [I1] [W5] |
| Stream length | 64 TiB [R4], multiple of the logical sector size [R5] |
| Offsets | Every range inside its file; blob records are contiguous [P1]; streams [R7] and raw extents must not overlap [G16] [G21] |

Counts are compared with the bytes actually remaining before any buffer is reserved, so a small file cannot request a large allocation.

## 13. Locks, publishing and deleting

Programs that write to the same repository must agree on these rules [-].

**Lock primitive.** OS locks on whole files, taken without waiting: `flock` on Linux and macOS, `LockFileEx` over the whole byte range on Windows. POSIX `fcntl` record locks are not a substitute, because on Linux they do not exclude `flock` locks. Lock files are regular files and are opened without following links. `locks/writer` is empty or holds one zero byte, and a longer file is refused [-]; nothing is written to `locks/readers`. A writer creates `locks/readers` if it is absent. If it is absent on a read-only file system, a reader goes on without a lock. What is known over SMB comes from one setup only, a share of a Windows Server 2025 machine that it opens itself (`\\localhost`, CI runs 52310072137 and 52311976505): these locks exclude each other through the same share, a second share and the local path; when the server closes an open lock file, the client's handle stops working and the lock stays until that handle is closed. **Not verified:** Samba, locks between operating systems, a dropped or interrupted connection, and any real network or NAS. A directory flush is refused on such a share (error 1) [-]; a writer then goes on and warns that names are not durable ([architecture.md](architecture.md) section 7).

| Operation | `locks/writer` | `locks/readers` |
|---|---|---|
| Create, backup, rebuild index | exclusive | none |
| Restore, list, verify | none | shared |
| Verify that retires damaged packs | exclusive | shared |
| Forget | exclusive | exclusive |
| Prune | exclusive throughout | exclusive, while it deletes |

Whoever takes both takes `locks/writer` first.

**Checking a lock.** A lock can be lost while its holder runs, so it is checked by a request through the handle that holds it, which the server has to answer, not a cache of the client. An error means that the lock is lost. A lost lock is never taken again within the same operation.

| Lock | Check |
|---|---|
| `locks/writer` | Write the zero byte through the held handle and flush it |
| `locks/readers` | Ask for a property of the open file; nothing is written |

- Right before each deletion of a published file, the writer lock is checked, and the readers lock too if the operation holds it exclusively. If a check fails, nothing more is deleted.
- Right before a restore first changes its target, it checks the readers lock, and stops if it is lost. Later losses do not stop it, because each chunk is checked before it is written.
- On a read-only file system, where a reader has no lock, there is nothing to check.

**Publishing.** A file is written under `tmp/`, flushed and renamed to its final name, which must not exist [-]. A published file is never changed. Only the holder of the writer lock publishes, and it may delete what it finds in `tmp/`.

**Commit order.** Packs, then the index files that list them, then the manifest. The manifest is published only once every pack and index file it needs is durable, names included, also those from earlier runs. Right before that, the writer writes the zero byte to `locks/writer` through the held handle and flushes it. If this fails, the lock may be lost, and nothing is published.

**Reuse.** A writer does not rely on a copy in a pack that a readable tombstone lists. While a tombstone is damaged or cannot be read, it reads each stored blob before relying on it.

**Deleting.** Each step is durable before the next one starts.
- A manifest is deleted only on request, after the names of all other manifests, all index files and all packs were made durable.
- A pack is deleted only if a readable tombstone that lists it is at least 72 h old, no copy in it is relied upon, and every live blob in it was read intact from another pack. The age is the modification time of `locks/writer`, right after writing to it, minus that of the tombstone, both by the clock of the storage. A tombstone from the future is new.
- An index file is deleted only after an index that supersedes it is durable.
- A tombstone is deleted once all its packs are gone. [architecture.md](architecture.md) section 8 has the rules for damaged ones and the full order of prune.
