// Asks WMI for the state of BitLocker. See shim.h.
#define NOMINMAX
#include "com.h"

#include <wbemidl.h>
#include <wrl/client.h>

using Microsoft::WRL::ComPtr;

namespace {

constexpr auto kWrongType = static_cast<HRESULT>(WBEM_E_TYPE_MISMATCH);

struct Variant {
    VARIANT value;

    Variant() noexcept { VariantInit(&value); }
    Variant(const Variant&) = delete;
    Variant& operator=(const Variant&) = delete;
    ~Variant() { VariantClear(&value); }
};

HRESULT Connect(ComPtr<IWbemServices>& services) noexcept {
    ComPtr<IWbemLocator> locator;
    HRESULT hr = CoCreateInstance(CLSID_WbemLocator, nullptr, CLSCTX_INPROC_SERVER,
                                  IID_PPV_ARGS(locator.GetAddressOf()));
    if (FAILED(hr)) return hr;
    const UniqueBstr path(SysAllocString(L"ROOT\\CIMV2\\Security\\MicrosoftVolumeEncryption"));
    if (path == nullptr) return E_OUTOFMEMORY;
    // The flag limits the wait to 2 minutes.
    hr = locator->ConnectServer(path.get(), nullptr, nullptr, nullptr,
                                WBEM_FLAG_CONNECT_USE_MAX_WAIT, nullptr, nullptr,
                                services.GetAddressOf());
    if (FAILED(hr)) return hr;
    // This namespace takes encrypted connections only.
    return CoSetProxyBlanket(services.Get(), RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, nullptr,
                             RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IMPERSONATE, nullptr,
                             EOAC_NONE);
}

HRESULT ReadNumber(IWbemClassObject* object, const wchar_t* name, uint32_t& number) noexcept {
    Variant property;
    const HRESULT hr = object->Get(name, 0, &property.value, nullptr, nullptr);
    if (FAILED(hr)) return hr;
    // How WMI hands over a uint32. A missing value has another type.
    if (property.value.vt != VT_I4) return kWrongType;
    number = static_cast<uint32_t>(property.value.lVal);
    return S_OK;
}

bool IsVolume(const VARIANT& device_id, const VolumeName& volume) noexcept {
    return device_id.vt == VT_BSTR && device_id.bstrVal != nullptr &&
           CompareStringOrdinal(device_id.bstrVal, -1, volume.units, -1, TRUE) == CSTR_EQUAL;
}

// WBEM_E_NOT_FOUND at the end.
HRESULT NextObject(IEnumWbemClassObject* objects, ComPtr<IWbemClassObject>& next) noexcept {
    ULONG count = 0;
    const HRESULT hr =
        objects->Next(static_cast<long>(kStepLimitMs), 1, next.ReleaseAndGetAddressOf(), &count);
    if (FAILED(hr)) return hr;
    // Neither a timeout nor the end is a failure to WMI.
    if (hr == WBEM_S_TIMEDOUT) return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    return count == 0 ? static_cast<HRESULT>(WBEM_E_NOT_FOUND) : S_OK;
}

HRESULT FindVolume(IWbemServices* services, const VolumeName& volume,
                   ComPtr<IWbemClassObject>& found) noexcept {
    const UniqueBstr class_name(SysAllocString(L"Win32_EncryptableVolume"));
    if (class_name == nullptr) return E_OUTOFMEMORY;
    ComPtr<IEnumWbemClassObject> volumes;
    HRESULT hr = services->CreateInstanceEnum(class_name.get(),
                                              WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                                              nullptr, volumes.GetAddressOf());
    if (FAILED(hr)) return hr;
    for (;;) {
        hr = NextObject(volumes.Get(), found);
        if (FAILED(hr)) return hr;
        Variant device_id;
        hr = found->Get(L"DeviceID", 0, &device_id.value, nullptr, nullptr);
        if (FAILED(hr) || IsVolume(device_id.value, volume)) return hr;
    }
}

HRESULT AskLock(IWbemServices* services, IWbemClassObject* volume, uint32_t& lock) noexcept {
    Variant path;
    HRESULT hr = volume->Get(L"__RELPATH", 0, &path.value, nullptr, nullptr);
    if (FAILED(hr)) return hr;
    if (path.value.vt != VT_BSTR) return kWrongType;
    const UniqueBstr method(SysAllocString(L"GetLockStatus"));
    if (method == nullptr) return E_OUTOFMEMORY;
    ComPtr<IWbemCallResult> call;
    hr = services->ExecMethod(path.value.bstrVal, method.get(), WBEM_FLAG_RETURN_IMMEDIATELY,
                              nullptr, nullptr, nullptr, call.GetAddressOf());
    if (FAILED(hr)) return hr;
    ComPtr<IWbemClassObject> answer;
    hr = call->GetResultObject(static_cast<long>(kStepLimitMs), answer.GetAddressOf());
    if (FAILED(hr)) return hr;
    if (hr == WBEM_S_TIMEDOUT) return HRESULT_FROM_WIN32(ERROR_TIMEOUT);
    if (answer == nullptr) return E_UNEXPECTED;
    uint32_t result = 0;
    hr = ReadNumber(answer.Get(), L"ReturnValue", result);
    if (FAILED(hr)) return hr;
    // Anything but 0 is a failure, also what is no failure as an HRESULT.
    const auto failure = static_cast<HRESULT>(result);
    if (result != 0) return FAILED(failure) ? failure : E_FAIL;
    return ReadNumber(answer.Get(), L"LockStatus", lock);
}

HRESULT ReadState(const VolumeName& volume, SkuggaBitLocker& state) noexcept {
    ComPtr<IWbemServices> services;
    HRESULT hr = Connect(services);
    if (FAILED(hr)) return hr;
    ComPtr<IWbemClassObject> object;
    hr = FindVolume(services.Get(), volume, object);
    if (FAILED(hr)) return hr;
    uint32_t lock = 0;
    hr = AskLock(services.Get(), object.Get(), lock);
    if (FAILED(hr)) return hr;
    state.lock = lock;
    if (lock != 0) return S_OK;
    hr = ReadNumber(object.Get(), L"ProtectionStatus", state.protection);
    if (FAILED(hr)) return hr;
    return ReadNumber(object.Get(), L"ConversionStatus", state.conversion);
}

}  // namespace

int32_t skugga_bitlocker_state(const wchar_t* volume, uint32_t length,
                               SkuggaBitLocker* state) noexcept {
    if (volume == nullptr || state == nullptr) return E_POINTER;
    *state = SkuggaBitLocker{UINT32_MAX, UINT32_MAX, UINT32_MAX};
    VolumeName name;
    HRESULT hr = CopyVolumeName(volume, length, name);
    if (FAILED(hr)) return hr;
    hr = EnterCom();
    if (FAILED(hr)) return hr;
    return ReadState(name, *state);
}
