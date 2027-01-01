// One function for each step of a VSS backup. See shim.h.
#define NOMINMAX
#include "com.h"

#include <vss.h>
#include <vswriter.h>
#include <vsbackup.h>
#include <wrl/client.h>

#include <algorithm>
#include <cstring>
#include <cwchar>
#include <new>
#include <utility>

using Microsoft::WRL::ComPtr;

struct SkuggaVss {
    // Letting go of it is what removes the snapshots.
    ComPtr<IVssBackupComponents> components;
    // VSS is given these very fields, so they say what kind of backup it is.
    LONG context = -1;
    VSS_BACKUP_TYPE type = VSS_BT_UNDEFINED;
    // The writers still have to hear how the backup ended.
    bool is_underway = false;
    bool has_writer_status = false;

    SkuggaVss() = default;
    SkuggaVss(const SkuggaVss&) = delete;
    SkuggaVss& operator=(const SkuggaVss&) = delete;
    ~SkuggaVss() {
        if (is_underway) components->AbortBackup();
    }
};

namespace {

static_assert(sizeof(VSS_ID) == sizeof(SkuggaId));

SkuggaId FromVss(const VSS_ID& id) noexcept {
    SkuggaId result;
    std::memcpy(result.bytes, &id, sizeof result.bytes);
    return result;
}

// Returns whether all of the text fits. A missing one is empty.
bool CopyText(const wchar_t* from, SkuggaText& to) noexcept {
    to = SkuggaText{};
    if (from == nullptr) return true;
    const size_t length = wcsnlen(from, kTextCapacity + 1);
    to.length = static_cast<uint32_t>(std::min<size_t>(length, kTextCapacity));
    wmemcpy(to.units, from, to.length);
    return length <= kTextCapacity;
}

// Starts an asynchronous step and waits for its end.
template <class Start>
HRESULT Await(Start start) noexcept {
    ComPtr<IVssAsync> async;
    HRESULT hr = start(async.GetAddressOf());
    if (FAILED(hr)) return hr;
    hr = async->Wait(kStepLimitMs);
    if (FAILED(hr)) return hr;
    // S_OK does not mean that the step has ended: Wait returns it for a timeout too.
    HRESULT status = E_UNEXPECTED;
    hr = async->QueryStatus(&status, nullptr);
    if (FAILED(hr)) return hr;
    if (status == VSS_S_ASYNC_FINISHED) return S_OK;
    if (status == VSS_S_ASYNC_PENDING) {
        async->Cancel();
        return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    }
    return FAILED(status) ? status : HRESULT_FROM_WIN32(ERROR_CANCELLED);
}

HRESULT Initialize(SkuggaVss& session, LONG context, VSS_BACKUP_TYPE type) noexcept {
    HRESULT hr = session.components->InitializeForBackup(nullptr);
    if (FAILED(hr)) return hr;
    session.context = context;
    hr = session.components->SetContext(session.context);
    if (FAILED(hr)) return hr;
    // Whole volumes instead of components, no bootable system state, no partial files.
    session.type = type;
    return session.components->SetBackupState(false, false, session.type, false);
}

}  // namespace

int32_t skugga_vss_open(int32_t context, int32_t backup_type, SkuggaVss** session) noexcept {
    if (session == nullptr) return E_POINTER;
    *session = nullptr;
    HRESULT hr = EnterCom();
    if (FAILED(hr)) return hr;
    std::unique_ptr<SkuggaVss> opened(new (std::nothrow) SkuggaVss);
    if (opened == nullptr) return E_OUTOFMEMORY;
    hr = CreateVssBackupComponents(opened->components.GetAddressOf());
    if (FAILED(hr)) return hr;
    hr = Initialize(*opened, context, static_cast<VSS_BACKUP_TYPE>(backup_type));
    if (FAILED(hr)) return hr;
    *session = opened.release();
    return S_OK;
}

int32_t skugga_vss_kind(const SkuggaVss* session, int32_t* context, int32_t* backup_type) noexcept {
    if (session == nullptr || context == nullptr || backup_type == nullptr) return E_POINTER;
    *context = session->context;
    *backup_type = session->type;
    return S_OK;
}

int32_t skugga_vss_gather_metadata(SkuggaVss* session) noexcept {
    if (session == nullptr) return E_POINTER;
    IVssBackupComponents* components = session->components.Get();
    const HRESULT hr =
        Await([&](IVssAsync** async) { return components->GatherWriterMetadata(async); });
    if (FAILED(hr)) return hr;
    // VSS wants it gathered before a snapshot. Nobody reads it.
    return components->FreeWriterMetadata();
}

int32_t skugga_vss_start_set(SkuggaVss* session) noexcept {
    if (session == nullptr) return E_POINTER;
    VSS_ID set{};
    const HRESULT hr = session->components->StartSnapshotSet(&set);
    if (SUCCEEDED(hr)) session->is_underway = true;
    return hr;
}

int32_t skugga_vss_add_volume(SkuggaVss* session, const wchar_t* volume, uint32_t length,
                              SkuggaId* snapshot) noexcept {
    if (session == nullptr || volume == nullptr || snapshot == nullptr) return E_POINTER;
    VolumeName name;
    HRESULT hr = CopyVolumeName(volume, length, name);
    if (FAILED(hr)) return hr;
    // No provider is named, so VSS chooses one.
    VSS_ID id{};
    hr = session->components->AddToSnapshotSet(name.units, VSS_ID{}, &id);
    if (SUCCEEDED(hr)) *snapshot = FromVss(id);
    return hr;
}

int32_t skugga_vss_prepare(SkuggaVss* session) noexcept {
    if (session == nullptr) return E_POINTER;
    return Await([&](IVssAsync** async) { return session->components->PrepareForBackup(async); });
}

int32_t skugga_vss_gather_writer_status(SkuggaVss* session, uint32_t* count) noexcept {
    if (session == nullptr || count == nullptr) return E_POINTER;
    *count = 0;
    IVssBackupComponents* components = session->components.Get();
    if (std::exchange(session->has_writer_status, false)) components->FreeWriterStatus();
    HRESULT hr = Await([&](IVssAsync** async) { return components->GatherWriterStatus(async); });
    if (FAILED(hr)) return hr;
    session->has_writer_status = true;
    UINT writers = 0;
    hr = components->GetWriterStatusCount(&writers);
    if (SUCCEEDED(hr)) *count = writers;
    return hr;
}

int32_t skugga_vss_writer(SkuggaVss* session, uint32_t index, SkuggaWriter* writer) noexcept {
    if (session == nullptr || writer == nullptr) return E_POINTER;
    VSS_ID instance{};
    VSS_ID class_id{};
    BSTR name = nullptr;
    VSS_WRITER_STATE state = VSS_WS_UNKNOWN;
    HRESULT failure = S_OK;
    const HRESULT hr =
        session->components->GetWriterStatus(index, &instance, &class_id, &name, &state, &failure);
    const UniqueBstr owned_name(name);
    if (FAILED(hr)) return hr;
    writer->class_id = FromVss(class_id);
    writer->state = state;
    writer->failure = failure;
    CopyText(name, writer->name);
    return S_OK;
}

int32_t skugga_vss_create_snapshots(SkuggaVss* session) noexcept {
    if (session == nullptr) return E_POINTER;
    return Await([&](IVssAsync** async) { return session->components->DoSnapshotSet(async); });
}

int32_t skugga_vss_snapshot(SkuggaVss* session, const SkuggaId* id,
                            SkuggaSnapshot* snapshot) noexcept {
    if (session == nullptr || id == nullptr || snapshot == nullptr) return E_POINTER;
    VSS_ID vss_id;
    std::memcpy(&vss_id, id->bytes, sizeof vss_id);
    VSS_SNAPSHOT_PROP properties{};
    const HRESULT hr = session->components->GetSnapshotProperties(vss_id, &properties);
    if (FAILED(hr)) return hr;
    const bool has_device = CopyText(properties.m_pwszSnapshotDeviceObject, snapshot->device);
    const bool has_volume =
        CopyText(properties.m_pwszOriginalVolumeName, snapshot->original_volume);
    VssFreeSnapshotProperties(&properties);
    return has_device && has_volume ? S_OK : HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER);
}

int32_t skugga_vss_complete(SkuggaVss* session) noexcept {
    if (session == nullptr) return E_POINTER;
    const HRESULT hr =
        Await([&](IVssAsync** async) { return session->components->BackupComplete(async); });
    if (SUCCEEDED(hr)) session->is_underway = false;
    return hr;
}

int32_t skugga_vss_abort(SkuggaVss* session) noexcept {
    if (session == nullptr) return E_POINTER;
    session->is_underway = false;
    return session->components->AbortBackup();
}

void skugga_vss_release(SkuggaVss** session) noexcept {
    if (session == nullptr) return;
    const std::unique_ptr<SkuggaVss> released(std::exchange(*session, nullptr));
}
