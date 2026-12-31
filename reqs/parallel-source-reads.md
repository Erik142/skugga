## Feature: Read the backup source with several requests in flight
status:            ready
priority:          must
version:           1.0

### Problem Statement
A daily backup reads all used space and stores little, so its run time is the time for reading the source. Today one thread reads one chunk after the other, and an NVMe SSD waits most of that time. A prototype with four requests of 1 MiB in flight read the same image in 1.0 to 1.6 s instead of 4.8 to 5.2 s (6 GiB, no changes, not cached, M1 Max). This feature brings that into the backup, before the Windows disk source is built on the same trait.

Constraints: the source is an NVMe SSD, and the repository is on a mechanical SATA disk in the same PC. The repository keeps its single writer, and this change adds no parallel access to it. No new dependency, no async runtime, no change of the repository format. Pipeline: [architecture sections 3 and 5](../docs/architecture.md).

Terms: *chunk*, *region*, *used*, *unit* as in [image-backup](image-backup.md). *Request* = one `read_at` call for the content of one or more chunks. *Reading order* = the order in which a single thread would read: by stream as in the manifest, then by region, in each region first its allocation data, then its chunks by position.

Actors, inputs and outputs are those of image-backup; nothing is added.

### Functional Requirements
**Source**
- FR-01 [Must]: `BlockSource` shall require `Sync`, and its documentation shall say that several threads may call `read_at` at once for any ranges, and that a source has to serve them in parallel to gain from it. It shall also say that a failed call must not affect later ones, and that ranges and buffers need not be aligned for a device. All signatures stay.
- FR-02 [Must]: An open image file shall return the right bytes to several threads that read at once.

**Requests**
- FR-03 [Must]: The system shall read chunks with up to 4 requests in flight.
- FR-04 [Must]: A request shall cover consecutive chunks with used units, inside one region, of at most 1 MiB in total, or a single chunk if chunks are larger than 512 KiB.
- FR-05 [Must]: The system shall not read a chunk without used units.
- FR-06 [Must]: The system shall create the same map ids and the same content whatever the order in which requests finish.
- FR-07 [Must]: What is read or planned ahead shall be bounded by a fixed pool of buffers, so that NFR-01 of image-backup still holds. At least 19 workers shall fit at every chunk size.

**Errors and cancel**
- FR-08 [Must]: If reads of the source fail, then the system shall return the error that comes first in reading order, with the offset that BR-01 defines, even if a later read failed sooner.
- FR-09 [Must]: If a read of the source has failed, then the system shall start no request that is later in reading order. It shall still read all earlier ones, also those that have not started, because FR-08 needs their result, and buffers have to come back until then.
- FR-10 [Must]: When cancelled, the system shall start at most one more read for each of the 4 readers, and return `Cancelled`. That also holds while it reads earlier requests or looks for the position after an error.
- FR-11 [Must]: If the repository fails, then the system shall start at most one more read for each of the 4 readers, and return that error.

### Business Rules
- BR-01: Offset of `Source`:

  | What failed | Offset | Error |
  |---|---|---|
  | Request of one chunk | Start of the chunk | That of the read |
  | Request of several chunks | They are read again one by one, up to the first that fails: start of that chunk | That of the second read |
  | The same, but all chunks can be read now | Start of the request. The backup fails all the same | That of the first read |
  | Allocation data of a region | Start of that read, as before | That of the read |

- BR-02: A source error counts from the moment when it is settled: all earlier requests are done and its position is known. Of a settled source error, a cancel and a repository error, the first in time is returned.

### Design decisions
- The calling thread plans regions and requests, reads allocation data, reports progress and watches for a cancel. Four reader threads read, workers hash and compress, one writer stores. The number of workers means the same as before.
- Reads of tables and allocation data stay on the calling thread, one at a time. They are not requests, so one of them can be in flight besides the 4 of FR-03.
- The pool has 2 buffers per worker and 1 per reader, each as large as the largest request. With chunks of 4 MiB the limit of workers drops from 20 to 19.
- 4 requests and 1 MiB are constants, without a CLI option or a field in `BackupOptions`.
- No submit-and-complete interface. Windows runs the requests on one synchronous handle one after the other, so the disk source will use one handle per request or overlapped I/O inside `read_at`.

### Error Cases
| Condition | Expected behaviour |
|---|---|
| Bad sector, or several | `Source` by FR-08 and BR-01; no backup |
| Read fails once and then succeeds | `Source`; no backup |
| Image changed or cut off during the run | `Source` that says to unmount the image, as before; the offset depends on which reads were already done |
| Repository full or vanished while readers read or wait | `StorageFull` or `Storage`; all threads end |

### Acceptance Criteria
One criterion = one test. Chunks have 64 KiB unless stated, so 16 of them make a full request. Test sources tell requests from reads of allocation data by their position.

**Requests**
- AC-01 `four_requests_are_in_flight` (FR-03): Given 1 worker, a partition of 256 used chunks (16 requests), and a source whose first requests return only when 4 are in progress or 10 s have passed, When backed up, Then the 4 meet before that limit And there are never more than 4.
- AC-02 `result_is_independent_of_read_timing` (FR-06, property): Given random layouts and chunk sizes from 64 KiB to 4 MiB, a source that delays each read at random and one that lets only one read run at a time, When each is backed up into its own repository, Then all map ids are equal And all used units equal the image.
- AC-03 `unused_chunks_are_never_read` (FR-05): Given a partition in which used and unused chunks alternate, and one with single unused chunks between runs of 40 used ones, When backed up, Then no read touches an unused chunk And each used chunk is read exactly once.
- AC-04 `requests_are_bounded` (FR-04): Given a fully used partition of two regions with chunks of 64 KiB, and one of 9 chunks for each of 256 KiB, 1 MiB and 4 MiB, all with a short last chunk, When backed up, Then each request starts and ends at the limit of a chunk, stays inside one region and has at most 1 MiB, or one chunk of 4 MiB And with 64 KiB and 256 KiB there are requests of exactly 1 MiB.

**Errors**
- AC-05 `error_names_the_first_bad_chunk_of_a_request` (FR-08): Given a bad sector in the first, the sixth and the last chunk of a full request, and in a chunk of 4 MiB, When backed up, Then `Source` has the start of that chunk And the chunk of 4 MiB was read once.
- AC-06 `earlier_bad_chunk_wins_over_a_faster_later_one` (FR-08): Given two bad places in different requests, and a source that holds back the earlier request until the later one has failed, When backed up, Then `Source` has the earlier chunk and its error.
- AC-07 `bad_chunk_wins_over_later_bad_allocation_data` (FR-08, FR-09): Given allocation data of the second region that cannot be read, and a bad chunk in the last request of the first region, held back until the allocation data has failed, with 1 worker, so that earlier requests still wait for buffers, When backed up, Then `Source` has the chunk And without the bad chunk it has the allocation data.
- AC-08 `read_that_fails_only_once_still_fails_the_backup` (FR-08): Given a request of 16 chunks that fails once and can be read afterwards, When backed up, Then `Source` has the start of the request and the first error And there is no new backup.
- AC-09 `no_later_request_starts_after_an_error` (FR-09): Given 64 full requests that take 20 ms each, of which the first has a bad last chunk, and 20 ms for each chunk that is read again, When backed up, Then fewer than 16 of the others were started.

**End of the threads**
- AC-10 `cancel_starts_at_most_one_more_read_per_reader` (FR-10): Given 4 workers, 64 full requests, a cancel at 20 random reads, and one between the reads that look for a bad chunk, When the call returns, Then it returned `Cancelled` within 10 s, at most 4 reads of chunks started after the cancel And the backup list is unchanged.
- AC-11 `all_readers_end_after_a_failure` (FR-09, FR-11): Given 1 and 4 workers and a repository that stalls until nothing is read any more, so that readers wait for a buffer, and then a repository that is full, one that has vanished, and one that goes on while the read of one reader fails, all with 64 full requests, When backed up, Then the matching error is returned within 10 s, at most 4 requests start after the repository returned its error And the next backup succeeds.

**Memory and image files**
- AC-12 `backup_memory_is_bounded` (FR-07; exists): Given the image and the settings of NFR-01 of image-backup, 256 workers with chunks of 4 MiB, and 1000 with 64 KiB, When backed up, Then the peak is at most 512 MiB plus 64 bytes per blob.
- AC-13 `large_chunks_limit_the_number_of_workers` (FR-07; exists, new numbers): Given each valid chunk size, When 1, 16 and 1000 workers are wanted, Then there are 1, 16 and at least 19, and exactly 19 with chunks of 4 MiB.
- AC-14 `image_file_is_read_by_several_threads` (FR-02): Given an open image file and 8 threads that each read 1000 random ranges, When they run at once, Then every read returns the bytes of its range And a read beyond the end fails with `UnexpectedEof`.

### Non-Functional Requirements
- NFR-01: On the development Mac, a run without changes on an image of at least 6 GiB that is not cached takes at most half the time of commit 90d3d7e, measured the same way. A first backup of it takes at most 10 % longer than before. Both are medians of 5 runs, with 256 KiB chunks.
- NFR-02: architecture.md section 5 has a table with both runs before and after, the machine, the commit and how the cache was avoided.
- NFR-03: All existing tests of image-backup pass. Test sources and test images may be adapted to larger and parallel reads. What the tests assert about results, errors, ending and earlier backups is not weakened. One exception: the test for cancel allows one more read in total today, and gets the bound of FR-10.

### Verification
| Requirement | Method |
|---|---|
| FR-02 to FR-11 | Test: the AC naming that FR |
| FR-01 | The build (`Sync`); inspection of the documentation |
| NFR-01, NFR-02 | Demonstration: the table |
| NFR-03 | Test run on macOS, Linux and Windows; inspection of the changed tests |

### Required document changes
To be made with the implementation:
- **architecture.md** section 3: `read_at` can be called by several threads. Section 5: the readers in the diagram, BR-01 and BR-02 instead of "the first error closes the queues", the table of NFR-02. Section 6: a cancel is checked before each request.
- **Documentation of `Backup::run`**: it says that only the calling thread reads the source.
- **[vss-backup](vss-backup.md)**: a requirement and a criterion that its disk source serves 4 calls of `read_at` at once.

### Out of Scope
- The Windows disk source, and with it the gain on Windows - [vss-backup](vss-backup.md).
- Parallel reads of an image file on Windows - Q19.
- Restore, verify, and flushing packs outside the lock - changes of their own.
- Retrying or skipping bad sectors - needs its own spec; see FR-17 of [format-freeze](format-freeze.md).
- Reading only what has changed - not planned for part 1.

### Risks
- The figures come from a Mac with its repository on an SSD. The gain on the Windows PC is not known until the disk source exists.
- A source on a mechanical disk may gain nothing or lose time from 4 requests. Not measured.
- On a failing disk each bad read can take many seconds. BR-01 adds at most one more bad read per failed request.

### Assumptions
- A-01: The limit of 10 % for a first backup allows for the noise of the measurement. The aim is no loss.
- A-02: An error that goes away on the second read still means a source that cannot be trusted, so the backup fails, as it does today.

### Open Questions
- [x] Q19 Shall an image file on Windows also be read in parallel? Answer (2026-12-31): no, left out. It keeps one handle, so its reads are right but run one after the other; several handles belong to the disk source.
