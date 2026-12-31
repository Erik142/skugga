## Feature: Read ahead during verify and check on several threads
status:            ready
priority:          should
version:           1.0

### Problem
A full verify reads one data blob, decodes it, checks it, and only then reads the next, all on one thread. The order is already good for a hard disk: pack by pack, by offset. But the disk waits while a blob is decoded and checked, and one core does all of that. On the Mac (repository on an SSD), 1.3 GiB as stored take 7.2 to 7.4 s, and a prototype with several threads took 1.3 s. On the user's PC (repository on a SATA hard disk) verify was not measured. There the disk becomes the limit, so the gain is smaller.

All FRs, ACs and NFRs of [repository-maintenance](repository-maintenance.md) stay valid, with one refinement of FR-01 and its AC-01: "once" and "exactly" mean that each needed copy is in exactly one request and is read again only if that request fails. Bytes in gaps may be read too, and are ignored.

Terms, as in [restore-in-pack-order](restore-in-pack-order.md): *record* = a stored blob in a pack. *Request* = one read of neighbouring records of one pack. *Gap* = bytes between two needed records. *Single read* = reading one record on its own.

### Constraints (decided)
- C-01: Requests hold every copy that the last pass of verify reads today: the referenced data blobs, and with `--retire-damaged` also all data blobs and region maps that no backup refers to. Manifests, index files, tombstones, pack directories and referenced region maps are read as today, before the first request. `verify --quick` starts no thread.
- C-02: Restore and verify share one implementation of requests, reader, decoders and memory limit. It moves from `skugga-engine` to `skugga-repo`. For each record it says whether it is good, was not read, or is bad and why; a restore treats the last two alike, as today. What a restore does, does not change. `skugga-repo` gets the dependency `crossbeam-channel`, which `skugga-engine` already has.
- C-03: The limits are those of restore: one reader; at most 4 decoders; at most 4 MiB from the first to the last byte of a request, 16 MiB decoded and gaps of 1 MiB; at most 128 MiB requested and not yet handled. A single larger record is admitted alone.
- C-04: Requests follow the order in which verify reads today. They are planned as they are needed: a list of all of them would grow with the repository.
- C-05: Only the calling thread changes the findings and the counters. It handles the records in the order of the requests, so the report does not depend on timing.
- C-06: A record that was read but does not decode or match its id is bad. It is not read again, so that a disk or cable that returns wrong data now and then is still noticed.
- C-07: If a pack cannot be opened or a request fails, each of its needed records gets a single read, and its result counts. An unreadable gap or neighbour is therefore never reported as damage of a good record. Accepted change: a failure to open or read that does not happen again in the single read is not reported. Today it is, as a file that could not be read.
- C-08: Cancel is checked before each request and before each record is handled. A cancel before the last record was handled gives `Cancelled`. Unlike today, this includes one during the last read.
- C-09: No thread outlives the call. If a thread panics, the call panics too. Verify never waits forever.
- C-11: The copies to read are counted from the index before the first request. A report is returned only if as many records were handled; otherwise the call panics. So no missing result can end in a clean report.
- C-10: `blobs_read` and `bytes_read` count the needed records, as today, not the gaps and not a repeated read.

### Acceptance criteria
One criterion = one test. *Counting storage* logs each open and each read with its range.

**Reads**
- AC-01 `verify_joins_neighbouring_records`: Given 128 different data blobs of 64 KiB that do not compress, in one pack, When verified, Then after the maps the data takes 1 open and at most 3 reads And `blobs_read` and `bytes_read` are those of the single records.
- AC-02 `verify_reads_every_referenced_copy_once` (exists, adapted): Given the repository of today's test, When verified, Then each referenced data copy is covered by exactly one request, requests of a pack follow each other by offset (checked in AC-01, whose pack needs several), and each map is read once.
- AC-03 `quick_verify_reads_no_data_blobs` (exists): stays as it is.

**Damage**
- AC-04 `damage_is_reported_the_same_with_read_ahead` (property): Given random repositories with several packs and copies, and random damage (a changed byte, an unreadable range, a deleted or truncated pack), When verified, and when verified with `--retire-damaged`, once normally and once from a storage that fails every read of more than one record, so that each copy gets a single read, Then both runs agree in objects, kind and detail of the errors, affected backups, `is_damage`, counters and retired packs And the packs with bad copies are those that the test damaged.
- AC-05 `bad_gap_is_not_reported_as_damage`: Given an unreferenced record between two referenced ones that is damaged, or that makes every read covering it fail, When verified, Then the report is clean.
- AC-06 `unreadable_record_does_not_hide_its_neighbours`: Given a request whose first, middle or last record cannot be read, When verified, Then only that record is bad, so that a backup without it is not affected, And all others were read.
- AC-07 `wrong_data_is_reported_although_a_second_read_is_good`: Given a storage that returns one changed byte in the first read of a record only, When verified, Then the pack is reported And the record was not read again.

**Order, errors and threads**
- AC-08 `verify_report_does_not_depend_on_timing`: Given random delays in each storage call and two bad records with different `Corrupt` details in different requests of one pack, When verified 10 times, Then all reports are equal And the pack has the error of the record that comes first.
- AC-09 `ended_verify_leaves_no_thread_behind`: Given an undamaged repository, a storage that disappears from each operation on, and a cancel at each operation up to the last but one, When verified, Then the call returns within 30 s with `Storage` or `Cancelled`, no storage call is running, no file is open and none is opened later.
- AC-10 `cancel_ends_verify` (exists): stays as it is. At most one request starts after a cancel (`at_most_one_request_starts_after_a_cancel`), and no single read (`cancel_ends_the_single_reads`).
- AC-11 `thread_that_dies_never_gives_a_report`: Given a storage that panics in each data read in turn, When verified, Then the call ends within 30 s with a panic or an error, never with a report.
- AC-14 `missing_result_never_gives_a_report` (unit test): Given a result that never comes for one of several requests, When the records are handled, Then the call panics and gives no report.
- AC-15 `retiring_reads_unreferenced_copies_ahead`: Given an unreferenced data blob and an unreferenced map, each damaged, When verified with `--retire-damaged`, Then both packs are retired And a plain verify reads neither.
- AC-16 `failure_that_does_not_recur_is_not_reported`: Given a storage that fails the first read of a request only, When verified, Then the report is clean, all records were handled And the pack was opened again.

**Limits**
- AC-12 `verify_memory_is_bounded_with_read_ahead`: Given 1 GiB of chunks of 64 KiB, 256 KiB and 4 MiB, once as noise and once compressing at least 100 to 1, and a first request that fails and whose first single read takes 2 s, so that everything that can be read ahead is in memory, When verified, Then the peak stays within 160 MiB and 72 bytes per blob: the 128 MiB of C-03, and 32 MiB for everything else. NFR-01 of repository-maintenance allows 512 MiB.
- AC-13 `maintenance_memory_is_bounded` (exists, adapted): The limit of NFR-01 stays as it is, and the peaks for 250 000 and 1 000 000 blobs differ by at most 72 bytes per blob, for verify and retire plus two requests (32 MiB), because the number of requests in memory at the peak varies by almost two. Everything that can be read ahead is in memory in both runs.

**By hand**
- P-01: Given 1.3 GiB as stored on the Mac in the page cache, When verified before and after this change in the same benchmark run, Then the new verify is at least 2.5 times faster.
- P-02: Given the benchmark repositories of restore-in-pack-order P-01 on the user's PC, all rows cold, When only all packs are read, and when verified before and after this change, in the same benchmark run, Then the new verify takes at most 1.15 times as long as only reading And the times before and after are recorded in architecture.md. There is no goal for the gain itself, because the old time on a hard disk is unknown.

Actors, inputs, outputs and error cases are those of repository-maintenance; there are no new ones.

### Existing tests
All stay green and unchanged, with two exceptions. `verify_reads_every_referenced_copy_once` compares each read with one record, and will compare the records that the reads cover. `maintenance_memory_is_bounded` compares the peaks of two runs, which now also hold what was read ahead (AC-13; found during implementation). The tests of restore stay unchanged, apart from unit tests that move with their code.

### Out of scope
- The checks of `prune` and its repacking, which read in a loop of their own.
- Reading pack directories and region maps ahead, or in fewer reads.
- Progress of a verify, verifying only a part, and options for the limits.
- More than one reader: for restore it was measured on the hard disk and gained nothing.

### Risks
- The code of the restore moves. Its tests, which include damage, cancel, panics and memory, have to pass without changes.
- The tests need storage faults for a range of a file and for a first read only, which the fault storage does not have yet.
- An unreadable sector is tried twice, in the request and in the single read. On a hard disk each try can take seconds.
- On a fast SSD, 4 decoders can be the limit. A repository on an SSD is not what the user has.
- P-02 needs an unsigned program on the PC, which Smart App Control blocks. If it is on, P-02 stays NOT VERIFIED rather than having the user turn it off.

### Required document changes
- **architecture.md** section 5: the shared threads, and what differs between restore and verify (C-06). Section 8: verify reads data in joined requests.
- **index.md**: this file under Speed.

### Open questions
- None.
