// Read-only Agility 1.620.2 interfaces missing from the windows bindings.
// Keep the application description and GUID used to compile the database.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <initguid.h>
#include <wrl/client.h>
#include <d3d12.h>
#include <cstddef>
#include <cwchar>

using Microsoft::WRL::ComPtr;

namespace {
constexpr GUID kId{0x06e88fdc, 0x9c2a, 0x4275, {0xb5, 0xac, 0xaf, 0x73, 0x06, 0x7a, 0xad, 0x1b}};

// Match the typed stream suffix in asd.rs.
struct alignas(void*) Lookup {
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE kind;
    D3D12_SHADER_CACHE_SESSION_SUBOBJECT_DESC value;
};
static_assert(D3D12_SDK_VERSION == 620 && sizeof(void*) == 8);
static_assert(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PSDB == 30);
static_assert(D3D12_SHADER_CACHE_SESSION_SUBOBJECT_FLAG_NONE == 0);
static_assert(sizeof(Lookup) == 24 && offsetof(Lookup, value) == 8);
static_assert(offsetof(D3D12_SHADER_CACHE_SESSION_SUBOBJECT_DESC, Flags) == 8);
}

// Compare the pinned file handle to the path that D3D12 must reopen.
// A mapped drive, UNC target or redirected ancestor is not a local database.
extern "C" BOOL vodka_asd_local_file(HANDLE file, const wchar_t* path) noexcept {
    wchar_t resolved[1024]{};
    const DWORD size = GetFinalPathNameByHandleW(file, resolved, ARRAYSIZE(resolved), FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
    if (size < 7 || size >= ARRAYSIZE(resolved) || std::wcsncmp(resolved, L"\\\\?\\", 4)) return FALSE;
    const auto actual = resolved + 4;
    if (actual[1] != L':' || actual[2] != L'\\') return FALSE;
    if (!std::wcsncmp(path, L"\\\\?\\", 4)) path += 4;
    const wchar_t drive[]{actual[0], L':', L'\\', 0};
    return GetDriveTypeW(drive) == DRIVE_FIXED &&
           CompareStringOrdinal(actual, -1, path, -1, TRUE) == CSTR_EQUAL;
}

extern "C" HRESULT vodka_asd_identity() noexcept {
    // Keep optional SDK entry points out of the process import table.
    const auto d3d = GetModuleHandleW(L"d3d12.dll");
    if (!d3d) return E_NOINTERFACE;
    const auto get = reinterpret_cast<decltype(&D3D12GetInterface)>(GetProcAddress(d3d, "D3D12GetInterface"));
    if (!get) return E_NOINTERFACE;
    ComPtr<ID3D12ApplicationIdentity> identity;
    HRESULT hr = get(CLSID_D3D12ApplicationIdentity, IID_PPV_ARGS(&identity));
    if (FAILED(hr)) return hr;
    if (!identity) return E_NOINTERFACE;
    D3D12_APPLICATION_DESC d{};
    d.pExeFilename = L"vodka.exe";
    d.pName = L"VODKA private mesh test";
    d.pEngineName = L"VODKA private renderer";
    d.EngineVersion.Version = d.Version.Version = D3D12_MAKE_VERSION_NUMBER(1, 0, 0, 0);
    return identity->SetApplicationIdentity(&d, kId);
}

extern "C" HRESULT vodka_asd_open(ID3D12Device* device, const wchar_t* path,
                                   ID3D12ShaderCacheSession1** result) noexcept {
    if (!device || !path || !result) return E_INVALIDARG;
    *result = nullptr;
    ComPtr<ID3D12Device16> dev;
    HRESULT hr = device->QueryInterface(IID_PPV_ARGS(&dev));
    if (FAILED(hr)) return hr;
    if (!dev) return E_NOINTERFACE;
    D3D12_FEATURE_DATA_EXPLICIT_PSDBS feature{};
    hr = dev->CheckFeatureSupport1(D3D12_FEATURE_EXPLICIT_PSDBS, &feature, sizeof(feature), D3D12_SDK_VERSION);
    if (FAILED(hr)) return hr;
    if (!feature.ExplicitPsdbsSupported) return DXGI_ERROR_UNSUPPORTED;

    D3D12_CACHE_FILE_DESC part{};
    part.pPath = path;
    part.Types = D3D12_CACHE_VALUE_TYPE_FLAGS_OBJECT_CODE | D3D12_CACHE_VALUE_TYPE_FLAGS_METADATA;
    D3D12_SHADER_CACHE_SESSION_DESC1 spec{};
    spec.Mode = D3D12_SHADER_CACHE_MODE_FILE;
    spec.File.pDescs = &part;
    spec.File.NumDescs = 1;
    spec.File.Flags = D3D12_SHADER_CACHE_SESSION_FILE_FLAG_READ_ONLY |
                      D3D12_SHADER_CACHE_SESSION_FILE_FLAG_OPEN_EXISTING_ONLY;
    ComPtr<ID3D12ShaderCacheSession1> session;
    hr = dev->CreateShaderCacheSession1(&spec, IID_PPV_ARGS(&session));
    if (SUCCEEDED(hr)) *result = session.Detach();
    return hr;
}

extern "C" void vodka_asd_close(ID3D12ShaderCacheSession1* session) noexcept {
    if (session) session->Release();
}
