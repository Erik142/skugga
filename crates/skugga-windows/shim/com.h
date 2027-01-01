// What VSS and WMI both need.
#pragma once

#include <windows.h>
#include <oleauto.h>

#include <cstdint>
#include <memory>

#include "shim.h"

// The limit for each wait.
constexpr DWORD kStepLimitMs = 120000;

struct BstrFree {
    void operator()(BSTR text) const noexcept { SysFreeString(text); }
};
using UniqueBstr = std::unique_ptr<OLECHAR, BstrFree>;

// Makes COM usable on every thread that is in no apartment. The first call decides for the process.
HRESULT EnterCom() noexcept;

// The name of a volume, with a zero at the end.
struct VolumeName {
    wchar_t units[kTextCapacity + 1];
};

// E_INVALIDARG for a name that is empty, too long or has a zero in it.
HRESULT CopyVolumeName(const wchar_t* from, uint32_t length, VolumeName& to) noexcept;
