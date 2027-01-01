// Deletes one snapshot, for the tests alone. build.rs compiles this file only with the feature
// `delete-snapshots`. src/deletion.rs declares the same function.
#define NOMINMAX
#include "com.h"

#include <vss.h>
#include <vswriter.h>
#include <vsbackup.h>
#include <wrl/client.h>

#include <cstring>

using Microsoft::WRL::ComPtr;

// Deletes the snapshot with this id, whoever created it and also while it is read.
// VSS_E_OBJECT_NOT_FOUND (0x80042308) if there is none. The result is as in shim.h, but the call
// has no time limit.
extern "C" int32_t skugga_vss_delete_snapshot(const SkuggaId* id) noexcept {
    if (id == nullptr) return E_POINTER;
    HRESULT hr = EnterCom();
    if (FAILED(hr)) return hr;
    ComPtr<IVssBackupComponents> components;
    hr = CreateVssBackupComponents(components.GetAddressOf());
    if (FAILED(hr)) return hr;
    hr = components->InitializeForBackup(nullptr);
    if (FAILED(hr)) return hr;
    // Snapshots of every kind, so also one that another session holds for its backup.
    hr = components->SetContext(static_cast<LONG>(VSS_CTX_ALL));
    if (FAILED(hr)) return hr;
    VSS_ID snapshot;
    static_assert(sizeof snapshot == sizeof id->bytes);
    std::memcpy(&snapshot, id->bytes, sizeof snapshot);
    LONG deleted = 0;
    VSS_ID kept{};
    hr = components->DeleteSnapshots(snapshot, VSS_OBJECT_SNAPSHOT, TRUE, &deleted, &kept);
    if (FAILED(hr)) return hr;
    return deleted == 1 ? S_OK : E_UNEXPECTED;
}
