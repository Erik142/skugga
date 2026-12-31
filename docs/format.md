# skugga repository format, version 1.0

Status: approved. The format is **experimental until the end of milestone 3**; until then it may change without migration. After that, the rules in section 10 apply.

Conventions: integers are unsigned little-endian. Offsets and sizes are bytes unless stated. `id` is 32 bytes. GUIDs are stored in their on-disk GPT byte order. "Reserved" is written as zero and **must** be zero on read. Text is UTF-8 without a terminator. "Reject" means a typed error for that object.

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

| Off | Size | Field |
|---|---|---|
| 0 | 8 | Magic: `SKUGCONF`, `SKUGPACK`, `SKUGINDX`, `SKUGMANI`, `SKUGTOMB` |
| 8 | 2 | Major version = 1 |
| 10 | 2 | Minor version = 0 |
| 12 | 4 | Header length = 64 |
| 16 | 16 | Repository id (random; must match `repo.cfg`) |
| 32 | 16 | Object id (must match the file name; in `repo.cfg` equals the repository id) |
| 48 | 2 | Crypto suite: 0 = none; others reserved |
| 50 | 2 | Reserved |
| 52 | 4 | Incompatible feature flags: any unknown bit -> reject |
| 56 | 4 | Compatible feature flags: unknown bits ignored |
| 60 | 4 | Reserved |

**Trailer (40 bytes)**, ends config, index, manifest and tombstone files: 32-byte BLAKE3 hash of all preceding bytes, then `SKUGEND1`. A reader verifies the trailer before interpreting the payload.

If a file ends with `SKUGEND1` and the hash does not match, it is damaged, whatever its header says: a flipped bit in the version, suite or flags must not pass for a newer format. A later format that hashes differently therefore needs another end marker.

The same holds for packs, which have no trailer: if a pack ends with `SKUGPKE1` and its footer does not fit the file, or the footer hash does not match, it is damaged, whatever its header says. A later format with another footer therefore needs another end marker.

## 4. Sections (config and manifest payload)

| Off | Size | Field |
|---|---|---|
| 0 | 2 | Tag |
| 2 | 2 | Flags: bit 0 = critical; others reserved |
| 4 | 4 | Reserved |
| 8 | 8 | Body length |
| 16 | n | Body, then zero padding to a multiple of 8 |

Unknown tag: rejected if critical, skipped otherwise. A non-repeatable section appearing twice is rejected.

Known sections are written in the order of the table that defines them (section 8 for the manifest), and repeated ones by ascending stream index where they have one. Any other order is rejected, as is a known section whose critical flag differs from the table. Unknown sections may appear anywhere. A parser keeps the minor version and the compatible flags it read. Therefore a file without unknown sections re-encodes to identical bytes.

**Config section, tag 100, critical, 24 bytes**

| Off | Size | Field |
|---|---|---|
| 0 | 1 | Chunking: 1 = fixed; 2 reserved for content-defined |
| 1 | 1 | log2 of chunk size, 16 to 22 |
| 2 | 1 | Id kind: 1 = BLAKE3 with context; 2 reserved for keyed BLAKE3 |
| 3 | 1 | Reserved |
| 4 | 4 | Chunks per region = 1024 |
| 8 | 8 | Creation time, Unix seconds |
| 16 | 4 | Target pack size in bytes, at most 1 GiB; default 64 MiB. A writer closes a pack once its length reaches it, so 0 gives one blob per pack |
| 20 | 4 | Reserved |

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

| Off | Size | Field |
|---|---|---|
| 0 | 4 | Magic `BLOB` |
| 4 | 1 | Type: 1 data, 2 map |
| 5 | 1 | Encoding: 0 raw, 1 zstd (one frame) |
| 6 | 2 | Reserved |
| 8 | 4 | Raw length |
| 12 | 4 | Stored length |
| 16 | 32 | Id |

**Directory entry (48 bytes)**, in record order:

| Off | Size | Field |
|---|---|---|
| 0 | 32 | Id |
| 32 | 4 | Offset of the blob record |
| 36 | 4 | Stored length |
| 40 | 4 | Raw length |
| 44 | 1 | Type |
| 45 | 1 | Encoding |
| 46 | 2 | Reserved |

Records are contiguous: the first starts at offset 64, each next one directly after the padding of the one before it, and the directory directly after the last. A gap or an overlap is rejected. An id may appear in more than one entry, also within one pack; each entry is a copy (section 7).

**Footer (64 bytes)**

| Off | Size | Field |
|---|---|---|
| 0 | 8 | Directory offset |
| 8 | 4 | Directory entry count |
| 12 | 4 | Reserved |
| 16 | 8 | Total file length |
| 24 | 32 | BLAKE3 of file header, directory and footer bytes 0 to 23 |
| 56 | 8 | `SKUGPKE1` |

Nothing in a pack changes with a minor version (section 10).

The index can be rebuilt from pack footers alone. If a footer is damaged, records can still be found by walking blob headers; no `skugga` command does this yet.

## 7. Index file

Header (64) · payload · trailer (40).

| Part | Layout |
|---|---|
| Prefix (8) | u32 pack count, u32 superseded-index count |
| Superseded | 16-byte index object ids of superseded indexes |
| Per pack (32) | pack id 16, file length 8, blob count 4, reserved 4; followed by that pack's directory entries (48 each) |

An index that supersedes itself, or that lists a pack or a superseded index twice, is rejected.

**Supersession.** An index file is ignored if any readable index file of the repository names it as superseded: its packs are not used. Its own list of superseded indexes still counts, so an ignored index does not bring back the ones it replaced.

**Packs.** A writer lists only published packs. A listed pack may since have been deleted, because prune deletes packs before it publishes the index without them. Readers therefore tolerate a listed pack that is missing, or whose length differs from the listed one, and do not count its blobs as stored.

**Copies.** The same blob may be listed more than once, in several packs, in one pack or in several index files. All entries are copies; if one fails verification, readers try the others.

## 8. Manifest

Header (64; object id = backup id) · sections · trailer (40).

| Tag | Section | Critical | Count |
|---|---|---|---|
| 1 | Backup info | yes | 1 |
| 2 | Disk | yes | 1 |
| 3 | Raw extent | yes | One of each role for GPT, else none |
| 4 | Stream | yes | 1 to 128 |
| 5 | Omitted ranges | no | 0 to 1 per stream |
| 6 | Statistics | no | 0 to 1 |
| 7 | Failed writers | no | 0 to 1, only with source kind 1 |
| 8 | Unreadable ranges | yes | 0 to 1 per stream |

**Backup info**: created u64 (Unix seconds) · source kind u8 (1 disk, 2 volume, 3 disk image file) · reserved 7 · u16 lengths of tool version, host and label · reserved u16 · the three strings. Fixed part: 24 bytes. A disk image file has partition style GPT and follows all rules of a disk; only a volume has style "none".

**Disk (48 bytes)**

| Off | Size | Field |
|---|---|---|
| 0 | 4 | Logical sector size: 512 or 4096 |
| 4 | 4 | Physical sector size; equals the logical one if unknown, as for image files |
| 8 | 8 | Total sectors |
| 16 | 1 | Partition style: 0 none (volume backup), 1 GPT; 2 reserved for MBR |
| 17 | 7 | Reserved |
| 24 | 16 | Disk GUID |
| 40 | 4 | Partition count. For GPT: number of used entries = number of streams |
| 44 | 4 | Reserved |

**Raw extent**: disk offset u64 · length u32 · role u32 (1 = protective MBR, primary GPT header and entries; 2 = backup GPT) · bytes. Kept verbatim so that restore reproduces the original table.

An extent consists of whole sectors. The primary starts at offset 0 and ends with the sector that holds the end of the entries; the backup runs from the start of its entries to the end of the sector with its header. The backup need not be at the end of the disk.

A manifest with partition style GPT is rejected, when writing and when reading, unless all of this holds:

- There is exactly one raw extent of each role. Together they are a valid GPT for the recorded disk size and sector size: protective MBR, both headers with correct checksums and positions, headers that agree with each other, and partitions inside the usable range that overlap neither each other nor the tables.
- The disk GUID equals the one in the tables.
- The partition count, the number of used entries and the number of streams are equal. Each stream has the number of a different entry and the same type, GUID, attributes, name, first LBA and length.
- Raw extents and streams do not overlap each other.

**Stream** (one per partition or volume)

| Off | Size | Field |
|---|---|---|
| 0 | 4 | Stream index |
| 4 | 4 | Partition number: position in the entry array, from 1, unique; 0 for a volume backup |
| 8 | 16 | Partition type GUID |
| 24 | 16 | Unique partition GUID |
| 40 | 8 | GPT attributes |
| 48 | 8 | First LBA |
| 56 | 8 | Length in bytes |
| 64 | 4 | Allocation unit (cluster size): power of two, 512 to 2 MiB, at least the logical sector size |
| 68 | 1 | Content: 1 all sectors, 2 used units only, 3 not stored; 4 reserved for BitLocker ciphertext |
| 69 | 1 | Consistency: 0 n/a, 1 VSS, 2 locked, 3 stable double read, 4 image file whose size and modification time did not change during the backup. 4 is allowed only with source kind 3, and required there for stored streams. Content 3 has consistency 0 for every source kind |
| 70 | 1 | Source encryption: 0 none, 1 was BitLocker and is stored decrypted, 255 unknown |
| 71 | 1 | File system: 0 unknown, 1 NTFS, 2 FAT |
| 72 | 72 | GPT partition name, UTF-16LE |
| 144 | 8 | Volume serial number |
| 152 | 4 | Region count R |
| 156 | 4 | Reserved |
| 160 | 32 x R | Map blob ids in order |

R = ceil(length / (1024 x chunk size)), or 0 when content = 3.

**Omitted ranges**: stream index u32 · count u32 · entries of {offset u64, length u64, reason u32, reserved u32}. Reasons: 1 page file, 2 hibernation, 3 swap file, 4 shadow storage. Informational: restore already sees these units as unused.

**Statistics**: used bytes u64 · new raw bytes u64 · new stored bytes u64 · duration ms u64.

**Failed writers**: applications (VSS writers) that failed during the snapshot of the disk, so that their files may be in the state of a power cut. Without a failure there is no section.

| Off | Size | Field |
|---|---|---|
| 0 | 4 | Entry count n, 1 to 64 |
| 4 | 4 | Number of writers that failed, at least n; greater than n only if n = 64 |
| 8 | | n entries, one directly after the other |

| Off in entry | Size | Field |
|---|---|---|
| 0 | 16 | Class id of the writer, a GUID |
| 16 | 4 | Failure code (HRESULT), not 0 |
| 20 | 2 | Length m of the name in bytes, 0 to 1024 |
| 22 | 2 | Reserved |
| 24 | m | Name |

Entries are ascending by class id (as bytes), then name (as bytes), then code (as a number). Equal entries are allowed, because a writer can have several instances. The body ends with the last entry. A manifest that breaks one of these rules is rejected, when writing and when reading.

Rules for writers of the format, which readers do **not** check: a longer name is cut at the last whole character that fits, before the entries are sorted. If more than 64 failed, the first 64 in this order are recorded.

**Unreadable ranges**: stream index u32 · count u32 · entries of {offset u64, length u64}, in bytes from the start of the stream. The body is exactly 8 + 16 x count bytes long. The ranges are the parts of the source that could not be read. A manifest is rejected, when writing and when reading, unless all of this holds:

- The stream exists and has content 1 or 2, and there is at least one range. If everything was read, there is no section.
- Offset and length are multiples of the logical sector size, the length is not 0, and the range is inside the stream.
- Ranges are ascending and neither overlap nor touch, so that equal losses have one encoding.

Rules for writers, which readers do **not** check: all bytes of a range are stored as zeros. A range may be larger than what was unreadable, but holds only used units, which stay marked as used in the region map. A restore writes the stored bytes and tells the user what is missing.

The section is critical although a restore needs nothing from it: a program that skipped it would present a disk with holes as complete. No `skugga` command writes it yet.

## 9. Region map (blob type 2)

Describes up to 1024 consecutive chunks (256 MiB at the default size).

| Part | Size |
|---|---|
| Prefix | 16: magic `MAPR`, chunk count n (1 to 1024), allocation unit, bitmap length |
| Kinds | n bytes, zero-padded to a multiple of 8 |
| Ids | 32 x n |
| Used bitmap | one bit per allocation unit, least significant bit first, zero-padded to a multiple of 8. The bitmap length in the prefix does not count the padding |

| Kind | Meaning | Id | Restore |
|---|---|---|---|
| 0 unused | No used units | zero | Not written |
| 1 data | Stored blob | blob id | The whole chunk written |
| 2 zero | Used, all bytes zero | zero | The whole chunk reads as zeros |

A map has no version of its own; section 10 says how one from a newer version is judged.

Rules checked on read; a map or blob that breaks one is rejected:
- Kind 0 if and only if no bitmap bit covers the chunk. Unused trailing bitmap bits and all padding are zero.
- Kinds 0 and 2 have an id of zeros.
- In a stream with content "all sectors", every unit is used.
- The chunk count and bitmap length follow from the stream length, and the allocation unit is that of the stream. The last chunk and last allocation unit may be short; the raw length of a data blob equals the length of its chunk.

Rules for writers, which readers do **not** check:
- Bytes in unused units are **replaced with zeros before hashing**. Deleted-file remnants therefore neither enter the repository nor cause false changes. A restore writes a data chunk as stored.
- A used chunk of only zeros is stored as kind 2, not as a data blob.
- The space after an NTFS volume's last whole cluster (backup boot sector) is marked used.

Writers that follow all rules give each region exactly one encoding, so that equal regions deduplicate.

**Tombstone file**: header · u32 count · u32 reserved · 16-byte pack ids · trailer.

- A pack listed twice is rejected.
- A tombstone may list a pack that still has live blobs: writers do not reuse it, and prune empties it before deletion.
- A damaged tombstone is kept until bad packs are known again.

**Links.** All directories of a repository are real directories and all files regular files. Programs that list, publish or delete files refuse a link in place of a directory, because it can lead into another repository. Only the path of the repository itself may be a link.

## 10. Compatibility rules

- Unknown **major** version or incompatible flag: refuse to open. Never guess.
- Higher **minor** version: readable. Writing is refused, so an old program cannot drop information. For deleting, this applies to the version of every manifest, index and tombstone, not only of `repo.cfg`.
- A newer minor version may add enum values and give meaning to reserved fields of a payload. If the trailer hash of a config, index, manifest or tombstone file is right, its minor version is higher than the reader's and its payload cannot be read, the reader reports it as unsupported, not as damaged.
- A region map has no version of its own. For each manifest that refers to it, it is judged by the minor version of that manifest: if its id is right but its own bytes break a rule that section 9 has for reading, it is unsupported if that version is higher than the reader's, and damaged otherwise. A data blob whose raw length is not that of its chunk is damage in either case. A writer gives a manifest at least the minor version that its maps need, which readers do **not** check. A minor version may change maps only so that older readers reject them, never so that they restore something else.
- Packs and directory entries never change with a minor version: no new blob type or encoding, and no use of a reserved field in a blob record, a directory entry or a pack footer. Such a change needs an incompatible flag, set in each pack concerned and in each index file that lists one. Reserved fields of the footer stay zero even then, unless the end marker changes too. A reader without that flag refuses the whole repository, including older backups in it, because it cannot do without an index file.
- A version that adds a compatible flag, an optional section, an enum value or a use of a reserved field raises the minor version.
- New optional data uses a non-critical section or a compatible flag. Anything that changes how data must be restored uses a critical section, an incompatible flag or a new major version.
- Enum values not listed here are rejected.
- After the freeze, golden repositories for each released version stay in the test suite and must remain readable.

## 11. Encryption reservation

Not implemented in version 1.0. Reserved so that it needs no redesign:

- Chosen at creation, for the whole repository; no in-place conversion.
- `crypto suite` in each file header names the AEAD. A random data key is stored wrapped under a passphrase-derived key in `keys/`, so changing the passphrase does not rewrite data.
- Id kind 2 uses keyed BLAKE3, because plain hashes would let an observer test whether known content is present.
- Nonce and tag are stored inside a blob's stored bytes, and the limit of section 12 on the stored length applies to the bytes without this overhead; index and manifest payloads are encrypted as a whole. Headers and sizes remain visible, so size patterns leak.

**Until then:** checksums detect accidental damage, not tampering. Someone with write access to the repository can forge a consistent backup, including the programs in it. **Write access to the repository therefore equals administrator rights on every machine that is restored from it.** Grant it accordingly.

This does not excuse effects *outside* the repository. That a manipulated repository makes the program write to other files, for example through links, exhaust memory or crash is in scope now, without encryption, and is treated as a defect.

## 12. Parser limits

Checked before allocating. All arithmetic on file values is checked; overflow means reject.

| Item | Limit |
|---|---|
| `repo.cfg` | 64 KiB |
| Manifest | 64 MiB |
| Index file | 256 MiB (writers split) |
| Tombstone file | 16 MiB |
| Pack file | 1 GiB, 2^20 blobs |
| Data blob, raw | Repository chunk size |
| Map blob, raw | 2 MiB |
| Stored length | At most the raw length; equal when encoding is raw |
| Zstd output | Bounded to the declared raw length; more or less is rejected |
| Sections per manifest | 512 |
| Streams | 128 |
| Raw extent | 1 MiB |
| Failed writers | 64 entries |
| Each string | 1 KiB |
| Stream length | 64 TiB, multiple of the logical sector size |
| Offsets | Every range inside its file; blob records are contiguous (section 6); streams and raw extents must not overlap |

Counts are compared with the bytes actually remaining before any buffer is reserved, so a small file cannot request a large allocation.

## 13. Locks, publishing and deleting

Programs that write to the same repository must agree on these rules.

**Lock primitive.** OS locks on whole files, taken without waiting: `flock` on Linux and macOS, `LockFileEx` over the whole byte range on Windows. POSIX `fcntl` record locks are not a substitute, because on Linux they do not exclude `flock` locks. Lock files are regular files and are opened without following links. `locks/writer` is empty or holds one zero byte, and a longer file is refused; nothing is written to `locks/readers`. A writer creates `locks/readers` if it is absent. If it is absent on a read-only file system, a reader goes on without a lock. What is known over SMB comes from one setup only, a share of a Windows Server 2025 machine that it opens itself (`\\localhost`, CI runs 52310072137 and 52311976505): these locks exclude each other through the same share, a second share and the local path; when the server closes an open lock file, the client's handle stops working and the lock stays until that handle is closed. **Not verified:** Samba, locks between operating systems, a dropped or interrupted connection, and any real network or NAS. A directory flush is refused on such a share (error 1); a writer then goes on and warns that names are not durable ([architecture.md](architecture.md) section 7).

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

**Publishing.** A file is written under `tmp/`, flushed and renamed to its final name, which must not exist. A published file is never changed. Only the holder of the writer lock publishes, and it may delete what it finds in `tmp/`.

**Commit order.** Packs, then the index files that list them, then the manifest. The manifest is published only once every pack and index file it needs is durable, names included, also those from earlier runs. Right before that, the writer writes the zero byte to `locks/writer` through the held handle and flushes it. If this fails, the lock may be lost, and nothing is published.

**Reuse.** A writer does not rely on a copy in a pack that a readable tombstone lists. While a tombstone is damaged or cannot be read, it reads each stored blob before relying on it.

**Deleting.** Each step is durable before the next one starts.
- A manifest is deleted only on request, after the names of all other manifests, all index files and all packs were made durable.
- A pack is deleted only if a readable tombstone that lists it is at least 72 h old, no copy in it is relied upon, and every live blob in it was read intact from another pack. The age is the modification time of `locks/writer`, right after writing to it, minus that of the tombstone, both by the clock of the storage. A tombstone from the future is new.
- An index file is deleted only after an index that supersedes it is durable.
- A tombstone is deleted once all its packs are gone. [architecture.md](architecture.md) section 8 has the rules for damaged ones and the full order of prune.
