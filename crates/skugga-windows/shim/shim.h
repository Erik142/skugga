// The C ABI through which Rust uses VSS and asks about BitLocker. src/ffi.rs declares the same.
//
// - Every result is an HRESULT, passed on as VSS, COM or WMI gave it. Negative means failure.
//   A step that takes longer than 120 s ends with HRESULT_FROM_WIN32(ERROR_TIMEOUT).
// - A null pointer is E_POINTER. No function throws.
// - A session may move between threads, but takes one call at a time. No calling thread may be in
//   a single-threaded apartment of COM.
// - Text is UTF-16 with a length, without a zero in it.
#pragma once

#include <cstddef>
#include <cstdint>

constexpr uint32_t kTextCapacity = 260;

struct SkuggaVss;

// A GUID as it is in memory.
struct SkuggaId {
    uint8_t bytes[16];
};

struct SkuggaText {
    uint32_t length;
    wchar_t units[kTextCapacity];  // zero from `length` on
};

struct SkuggaSnapshot {
    SkuggaText device;  // without a backslash at the end
    SkuggaText original_volume;
};

struct SkuggaWriter {
    SkuggaId class_id;
    int32_t state;    // a VSS_WRITER_STATE
    int32_t failure;  // S_OK unless the writer failed
    SkuggaText name;  // cut if it is too long
};

// Each is UINT32_MAX if it is not known.
struct SkuggaBitLocker {
    uint32_t lock;        // 0 unlocked, 1 locked
    uint32_t protection;  // 0 off, 1 on, 2 unknown
    uint32_t conversion;  // 0 decrypted, 1 encrypted, 2 to 5 partly encrypted
};

static_assert(sizeof(wchar_t) == 2);
static_assert(sizeof(SkuggaId) == 16 && alignof(SkuggaId) == 1);
static_assert(sizeof(SkuggaText) == 524 && offsetof(SkuggaText, units) == 4);
static_assert(sizeof(SkuggaSnapshot) == 1048 && offsetof(SkuggaSnapshot, original_volume) == 524);
static_assert(sizeof(SkuggaWriter) == 548 && offsetof(SkuggaWriter, state) == 16);
static_assert(offsetof(SkuggaWriter, failure) == 20 && offsetof(SkuggaWriter, name) == 24);
static_assert(sizeof(SkuggaBitLocker) == 12 && offsetof(SkuggaBitLocker, protection) == 4);
static_assert(offsetof(SkuggaBitLocker, conversion) == 8);

extern "C" {

// The steps of a backup, in the order in which VSS wants them.

// `context` is a VSS_SNAPSHOT_CONTEXT, `backup_type` a VSS_BACKUP_TYPE. On failure `*session` is
// null and there is nothing to release.
int32_t skugga_vss_open(int32_t context, int32_t backup_type, SkuggaVss** session) noexcept;

// What VSS was given when the session was opened, as above.
int32_t skugga_vss_kind(const SkuggaVss* session, int32_t* context, int32_t* backup_type) noexcept;

int32_t skugga_vss_gather_metadata(SkuggaVss* session) noexcept;

// VSS_E_SNAPSHOT_SET_IN_PROGRESS (0x80042316) if another snapshot is being created. This step may
// then be tried again.
int32_t skugga_vss_start_set(SkuggaVss* session) noexcept;

// Adds a volume to the one set of the session. `volume` is its GUID path with a backslash at the
// end,
// `*snapshot` the id that its snapshot will have.
int32_t skugga_vss_add_volume(SkuggaVss* session, const wchar_t* volume, uint32_t length,
                              SkuggaId* snapshot) noexcept;

int32_t skugga_vss_prepare(SkuggaVss* session) noexcept;

// Asks all writers how they are. The answers stay until the next call.
int32_t skugga_vss_gather_writer_status(SkuggaVss* session, uint32_t* count) noexcept;

// The answer of one writer, from 0 to `count` - 1.
int32_t skugga_vss_writer(SkuggaVss* session, uint32_t index, SkuggaWriter* writer) noexcept;

int32_t skugga_vss_create_snapshots(SkuggaVss* session) noexcept;

// Also tells whether a snapshot still exists: VSS_E_OBJECT_NOT_FOUND (0x80042308) if not.
int32_t skugga_vss_snapshot(SkuggaVss* session, const SkuggaId* id,
                            SkuggaSnapshot* snapshot) noexcept;

// Tells the writers that the backup succeeded. The snapshots stay.
int32_t skugga_vss_complete(SkuggaVss* session) noexcept;

// Tells the writers that the backup failed. The snapshots stay.
int32_t skugga_vss_abort(SkuggaVss* session) noexcept;

// Aborts what is neither complete nor aborted, lets go of the snapshots of this session, which
// makes Windows remove them, and sets `*session` to null. Null is ignored, so a second call is
// harmless.
void skugga_vss_release(SkuggaVss** session) noexcept;

// The state of the volume, named as above. WBEM_E_INVALID_NAMESPACE (0x8004100E) if this Windows
// does not have BitLocker. Any other failure says nothing about the volume. If it is locked, only
// that is known.
int32_t skugga_bitlocker_state(const wchar_t* volume, uint32_t length,
                               SkuggaBitLocker* state) noexcept;

}  // extern "C"
