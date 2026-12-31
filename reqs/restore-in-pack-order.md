## Feature: Read the repository in pack order during a restore
status:            ready
priority:          should
version:           1.0

### Problem
A restore opens a pack and reads from it once for every chunk, in disk order and on one thread. On the user's PC (repository on a SATA hard disk, target on NVMe), 2 GiB take 29.0 s from a fresh backup and 33.5 s after 30 incremental runs. A prototype with one reader in pack order took 12.9 to 13.1 s and 18.2 to 19.5 s. The hard disk is the limit: four readers or parallel writes gained nothing.

All FRs, ACs and NFR-01 of [image-restore](image-restore.md) and FR-23 and FR-24 of [windows-storage](windows-storage.md) stay valid. This file only adds to them.

Terms: *window* = the chunks of 16 consecutive region maps, across partitions (4 GiB of disk with chunks of 256 KiB). *Record* = a stored blob in a pack. *Request* = one read of neighbouring records of one pack. *Gap* = bytes between two needed records. *Single read* = reading one chunk on its own as today, with all copies of its blob.

### Constraints (decided)
- C-01: The data records of a window are sorted by pack id and offset, and the windows follow each other in disk order. The plan covers one window, whatever the size of the disk. The calling thread reads its region maps after all chunks of the window before were written.
- C-02: One thread makes all requests. A request spans at most 4 MiB from its first to its last byte, gaps included, and at most 16 MiB decoded. A gap of up to 1 MiB is read along, a larger one starts a new request. A single record above these limits is a request of its own. A record that starts before the end of the previous one, as contradicting index files can say, starts a new request.
- C-03: A pack stays open over consecutive requests of a window, and at most one is open for requests. After a failed request it is opened again.
- C-04: As many threads as processors, but at most 4, decode the records and check each against its id.
- C-05: Only the calling thread uses the target and the progress sink. `BlockTarget` and `ProgressSink` do not change. Each data chunk is still one `write_at`. This also holds for the disk target of M3.
- C-06: Data chunks are written in the order of the requests, and within a request by offset in the pack. The first error in this order is reported, not the first in time.
- C-07: A blob that several chunks of a window use is read and decoded once and written to each place, one place right after the other in disk order. The length is checked for each place.
- C-08: If the pack cannot be opened, a request fails, or a record does not decode or match its id, each affected chunk gets a single read when its turn to be written comes. The error, if any, is that of the single read, and no single read follows it.
- C-09: No data is requested before `prepare` has succeeded. No table is written before every data chunk was written and all threads have ended.
- C-10: Cancel is checked before each chunk is written, as today, and before each request.
- C-11: No thread outlives the call. If a thread panics or ends early, the call returns or panics itself. It never waits forever and never writes a table.
- C-12: At most 128 MiB are requested and not yet written, counted as the bytes of the requests, gaps included, plus the decoded bytes. A single larger record is admitted alone. Room is taken in the order of C-06 and given back after the write, so the chunk that is written next always has room.
- C-13: The tables are written only if every data and zero place of all maps was written. This is counted, not concluded from the end of the threads.

### Acceptance criteria
One criterion = one test. *Counting storage* logs each open and each read with its range.

**Content and reads**
- AC-01 `random_series_restores_in_pack_order` (property): Given random images, chunk sizes from 64 KiB to 4 MiB, small and default pack sizes, 1 to 3 runs with changes in between, and in some cases more than 32 partitions (so at least 3 windows), When each backup is restored, Then each image equals its source.
- AC-02 `fresh_backup_needs_few_requests`: Given 128 different chunks of 64 KiB that do not compress, in one pack, When restored from a counting storage, Then after `prepare` the data takes 1 open and at most 3 reads And the region map takes 1 open and 1 read.
- AC-03 `window_is_read_in_pack_order`: Given 3 runs in packs of 4 chunks and at least 2 windows, When restored, Then in each window the requests of one pack follow each other, the packs come in ascending order of id And the offsets within a pack ascend without overlap.
- AC-04 `requests_keep_their_limits`: Given made-up index entries with a gap of 1 MiB and of 1 byte more, a span of 4 MiB and of 1 byte more, 16 MiB decoded and 1 byte more, a record above 4 MiB, and two that overlap, When planned, Then the first of each pair is one request and the second is two And the large record and each overlapping one is a request of its own.
- AC-05 `repeated_chunk_is_read_once_in_a_window`: Given a chunk that occurs 5 times in one window, in two partitions, and once in the next window, When restored, Then its record is read twice in total And all 6 places equal the source.

**Damage and failed reads**
- AC-06 `damaged_chunk_with_an_intact_copy_is_restored`: Given a record in the middle of a request that is damaged, unreadable, or in a deleted pack, and an intact copy in another pack, When restored, Then the image equals the source And the log has a request for the damaged copy.
- AC-07 `damaged_chunk_stops_after_the_chunks_before_it`: Given the first, a middle and the last record of a request damaged in turn, without another copy, When restored, Then `Corrupt` names the pack, exactly the chunks before it in the order of C-06 equal the source, its own place and all later ones read as zeros And the target has no table.
- AC-08 `bad_gap_does_not_fail_a_restore`: Given an unneeded record between two needed ones that is damaged, or that makes every read covering it fail, When restored, Then the image equals the source.

**Order, errors and threads**
- AC-09 `target_operations_do_not_depend_on_timing`: Given random delays in each storage call, When the same backup is restored 10 times, Then all operations on the target are the same in the same order And with two damaged chunks in different requests, each run reports the same one.
- AC-10 `failed_restore_leaves_no_thread_behind`: Given a target that fails at each operation in turn, a storage that fails from each operation on, and a cancel at each of both, all before the first table is written, When restored, Then the call returns within 30 s, no storage call is running, no file of the repository is open and none is opened later And the target is untouched (before `prepare`) or incomplete without a table.
- AC-11 `cancel_stops_writing_at_once`: Given at least 4 requests of 40 chunks and a cancel during each chunk write, When the call returns, Then no further target operation came And at most one request started after the cancel.
- AC-12 `tables_wait_for_the_slowest_chunk`: Given a storage that delays the request with the last chunk by 500 ms, When restored, Then the backup table is written only after every data chunk and a flush, in the order of image-restore AC-13 And no storage call runs from then on.
- AC-15 `every_place_is_written_exactly_once`: Given 3 windows with data, zero, unused and repeated chunks, When restored to a target that records operations, Then each data place has exactly one `write_at`, each zero place one `write_zeros`, unused ones none And all of these come before the backup table.
- AC-16 `thread_that_dies_never_completes_a_restore`: Given a storage that panics in each data read in turn, When restored, Then the call ends within 30 s with an error or a panic And no table was written.
- AC-17 `no_data_is_read_before_the_target_is_prepared`: Given a target that refuses in `prepare`, When restored from a counting storage, Then no data record was read And the plain error is returned.
- AC-18 `requests_go_on_after_a_failed_one`: Given a pack with 3 requests of which the first fails once, When restored, Then the pack is opened again, the other two are still single requests And the image equals the source.
- AC-19 `repeated_chunk_of_another_length_is_not_written`: Given a blob used at a place of its length and at one of another length, with the check in advance bypassed as in `chunk_of_another_length_is_never_written`, When restored, Then `Corrupt` names the manifest And the second place reads as zeros.

**Limits**
- AC-13 `restore_memory_is_bounded` (exists, extended): Given 4 GiB in chunks of 64 KiB, 256 KiB and 4 MiB, each once as noise and once as different chunks that compress at least 100 to 1, When restored to a target whose first write takes 2 s, so that everything that can be read ahead is in memory, Then the heap stays within NFR-01 of image-restore.
- AC-14 `progress_counts_only_what_was_written`: Given data, zero, unused and repeated chunks, When restored, Then at each event of the phase `Write` the bytes done are at most those of the chunks written so far plus the unused ones of the windows started so far, they never decrease And the last event has the total.

**By hand**
- P-01: Given the benchmark of the branch `feature/measure-restore-speed` on the user's PC with 2 GiB, 30 runs and 2 rounds, all rows cold, When the new restore and the one before this change run in the same benchmark run, Then the new one is at least 1.8 times faster for the fresh and 1.5 times for the scattered backup, as the mean of the rounds. The benchmark calls the restore of the product as "current restore", so it needs a copy of the old one for this.

Actors, inputs, outputs and error cases are those of image-restore; there are no new ones.

### Existing tests
All stay green, among them `restored_image_equals_source`, `random_images_round_trip`, `every_incremental_backup_restores_its_own_state`, `partition_of_several_regions_is_restored`, `interrupted_restore_never_looks_complete`, `storage_that_fails_leaves_the_target_untouched_or_reported`, `killed_restore_can_be_repeated`, `cancelled_restore_is_incomplete`, `full_target_is_reported_with_offset`, `lost_readers_lock_stops_a_restore_in_time` and `restore_goes_on_after_a_lost_lock`.

Three assume disk order. Only this may change in them:

| Test | What may change | What stays |
|---|---|---|
| `corrupt_chunk_is_never_written` | Which other intact chunks were written before the stop: those before the damaged one in pack order, not in disk order | The damaged chunk reads as zeros, `Corrupt` names the pack, no table, a repeated restore succeeds |
| `chunk_of_another_length_is_never_written` | The same | The chunk of the wrong length is not written, `Corrupt` names the manifest |
| `tables_are_written_last` | The order of the two data writes among each other | Everything before and after them |

`progress_is_monotonic_and_rate_limited` counts on one open per chunk to take time. The write phase now opens fewer files, so its delay may be raised. Its assertions stay.

### Out of scope
- Backup and verify, which read in their own order.
- Rescuing what is readable from a damaged backup.
- Changes of the format or of how packs are written.
- Several readers or writers: measured, no gain.
- An option in the CLI for any of these limits.

### Risks
- Not measured: a repository on an SSD or on a share, a raw disk target, real NTFS data, and an image larger than one window. Between two windows the disk waits until the last chunks are written, which should cost about 1 %.
- An unreadable sector is tried twice, once in the request and once in the single read. On a hard disk each try can take seconds.
- Smart App Control blocks unsigned builds of the benchmark, so P-01 needs the user to turn it off.

### Assumptions
- A-01: Zero chunks of a window are written before its data chunks, in disk order, and unused ones count as done then.
- A-02: Region maps are read one by one as today, at the start of their window. A map that cannot be read is an error after all chunks of the earlier windows.
- A-03: Of several copies of a blob, the plan takes the one that a single read tries first. An unusable one is covered by C-08.

### Required document changes
- **architecture.md** section 4, step 4: the order of the chunks and the single read (C-06, C-08). Section 5: the threads of a restore and their limits (C-01 to C-05, C-12). Section 6: cancel is also checked before each request (C-10).

### Open questions
- None.
