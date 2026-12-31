#include "com.h"

#include <objbase.h>

#include <cwchar>

namespace {

// Security as Microsoft gives it for a VSS requester since Windows 8. The writers call back into
// this process, so everyone may (no security descriptor); WMI needs to impersonate.
HRESULT StartCom() noexcept {
    // Never given back: a session can outlive the thread that opened it.
    CO_MTA_USAGE_COOKIE cookie = nullptr;
    const HRESULT hr = CoIncrementMTAUsage(&cookie);
    if (FAILED(hr)) return hr;
    return CoInitializeSecurity(nullptr, -1, nullptr, nullptr, RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                                RPC_C_IMP_LEVEL_IMPERSONATE, nullptr, EOAC_STATIC_CLOAKING,
                                nullptr);
}

}  // namespace

HRESULT EnterCom() noexcept {
    static const HRESULT result = StartCom();
    return result;
}

HRESULT CopyVolumeName(const wchar_t* from, uint32_t length, VolumeName& to) noexcept {
    if (length == 0 || length > kTextCapacity) return E_INVALIDARG;
    if (wmemchr(from, L'\0', length) != nullptr) return E_INVALIDARG;
    to = VolumeName{};
    wmemcpy(to.units, from, length);
    return S_OK;
}
