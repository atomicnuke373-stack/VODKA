// The layer's use of D3D12 Memory Allocator (D3D12MemAlloc.h, D3D12MemAlloc.cpp: AMD's, v3.3.0, as
// released; LICENSE.txt, NOTICES.txt), as C functions for `larp_gpu::texheap`.
//
// A texture is placed in a piece of a heap in one of the allocator's pools. Render and depth
// targets have a separate pool for the lowest resource heap tier. The non-target pools are
// separated by size and alignment.
// The pools have a fixed heap size. That is what keeps the allocator's own budget rule out: in its
// default pools, and in a pool that sizes its heaps itself, an allocation made while the process is
// over the system's budget gets a heap of its own before the heaps there are looked at
// (`CalcAllocationParams`, `AllocateMemory`), so their free space is never taken again and every
// texture is a heap. A pool with a fixed heap size has no such path. Whether a pool may make a heap
// is the caller's word (`grow`).
//
// A small texture is placed on 4 KiB where the host allows it (`on_4k`): at the default alignment
// every texture takes a multiple of 64 KiB, and most streamed textures are smaller than that. The
// allocator asks for it only on its own `CreateResource` path, which would own the texture; here
// the caller's `AllocateMemory` is given the sizes the device answers. These textures have heaps of
// their own: tens of thousands of pieces of a few KiB, taken and given back among pieces of
// megabytes, leave free space in which no large texture fits, and a heap is then made for one with
// hundreds of megabytes free (a drive as a Series S: 12 heaps made so with 600 to 870 MB free).
//
// The piece is the texture's private data, so it goes back to the allocator when the host destroys
// the texture, whoever held it last. It is held through a `Piece` of this file's, which counts what
// each heap of the pools holds: a heap goes back to the system only once it is empty, so the layer
// moves the textures out of the heaps that hold little (`larp_d3d12ma_sparse`,
// `larp_d3d12ma_relocate`, `crate::mips` `compact`), and those heaps empty. (LarpCity PR #5691.)
//
// No exception leaves this file: its functions are called from Rust, and an exception unwound
// across that boundary ends the process. The counts of the heaps grow a map and a vector, which may
// throw `std::bad_alloc` when the process is short of memory, as it is when the card is past its
// budget; each exported function catches what is thrown, gives back what it took (the allocator's
// allocation of a piece not yet held), and answers `E_OUTOFMEMORY` (`E_FAIL` for anything else),
// or for those that answer nothing, the empty answer. (LarpCity PR #5691.)
#include "D3D12MemAlloc.h"

#include <algorithm>
#include <atomic>
#include <mutex>
#include <shared_mutex>
#include <cstring>
#include <new>
#include <unordered_map>
#include <vector>

// For the tests (`texheap`): the next this many growths of the heaps' counts throw as an
// allocation that fails would. Zero otherwise. (LarpCity PR #5691.)
static std::atomic<int> fail_growths{0};

extern "C" void larp_d3d12ma_fail_growths(int count) { fail_growths = count; }

// Before each growth of the heaps' counts: throws where the tests asked it to.
static void growth() {
    int left = fail_growths.load();
    while (left > 0) {
        if (fail_growths.compare_exchange_weak(left, left - 1)) throw std::bad_alloc();
    }
}

// What `body` answers, or what it threw, as an HRESULT.
template <class Body>
static HRESULT guarded(Body&& body) noexcept {
    try {
        return body();
    } catch (const std::bad_alloc&) {
        return E_OUTOFMEMORY;
    } catch (...) {
        return E_FAIL;
    }
}

// {5C2E8E1B-93F4-4B0C-A6D1-3E7F0B2A9C44}
static const GUID PIECE = { 0x5c2e8e1b, 0x93f4, 0x4b0c, { 0xa6, 0xd1, 0x3e, 0x7f, 0x0b, 0x2a, 0x9c, 0x44 } };

namespace D3D12MA {
// D3D12MemAlloc.cpp: the TLSF worst-case search narrowed to the lists that can hold the allocation.
extern std::atomic<bool> g_LarpTlsfNarrowSearch;
}

// `larp_d3d12ma_create`'s flags.
static const UINT32 LARP_D3D12MA_INFO_CACHE = 1;
static const UINT32 LARP_D3D12MA_NARROW_SEARCH = 2;

// A description as a key: every field, no padding.
struct InfoKey {
    UINT64 words[6];
    bool operator==(const InfoKey& other) const { return std::memcmp(words, other.words, sizeof words) == 0; }
};

struct InfoKeyHash {
    size_t operator()(const InfoKey& key) const {
        UINT64 h = 0xcbf29ce484222325ull;
        for (UINT64 w : key.words) {
            h ^= w;
            h *= 0x100000001b3ull;
            h ^= h >> 29;
        }
        return static_cast<size_t>(h);
    }
};

static InfoKey key_of(const D3D12_RESOURCE_DESC* d) {
    InfoKey k;
    k.words[0] = static_cast<UINT64>(d->Dimension) | static_cast<UINT64>(d->Layout) << 32;
    k.words[1] = d->Alignment;
    k.words[2] = d->Width;
    k.words[3] = static_cast<UINT64>(d->Height) | static_cast<UINT64>(d->DepthOrArraySize) << 32 |
                 static_cast<UINT64>(d->MipLevels) << 48;
    k.words[4] = static_cast<UINT64>(d->Format) | static_cast<UINT64>(d->Flags) << 32;
    k.words[5] = static_cast<UINT64>(d->SampleDesc.Count) | static_cast<UINT64>(d->SampleDesc.Quality) << 32;
    return k;
}

// The most descriptions kept; past it the cache starts again.
static const size_t INFO_KEPT = 16384;

#ifdef LARP_TEXTURE_INFO_TRIALS
#include "texture_info.h"
#include <memory>
#include <chrono>
#include <thread>
static constexpr UINT32 LARP_BUDGET_TOTALS = 32;
static constexpr UINT32 LARP_BUDGET_PAGES = 64;
static constexpr UINT32 LARP_BUDGET_TRACK = 128;
static constexpr UINT32 LARP_MASK = 256;
static constexpr UINT32 LARP_MASK_CAPACITY = 512;
static constexpr UINT32 LARP_MASK_AUDIT = 1024;

static void configure_reads(D3D12MA::Allocator* allocator, UINT32 flags) {
    allocator->LarpConfigureReads((flags & LARP_BUDGET_TOTALS) != 0,
        (flags & LARP_BUDGET_PAGES) != 0, (flags & LARP_BUDGET_TRACK) != 0,
        (flags & LARP_MASK) != 0, (flags & LARP_MASK_CAPACITY) != 0,
        (flags & LARP_MASK_AUDIT) != 0);
}
#endif

struct Heaps {
    bool cache = false;
    std::shared_mutex infoLock;
    std::unordered_map<InfoKey, D3D12_RESOURCE_ALLOCATION_INFO, InfoKeyHash> infos;
#ifdef LARP_TEXTURE_INFO_TRIALS
    texture_info::Trial trial;
    bool localTotals = false;
    bool fixture = false;
    std::atomic<UINT32> pendingPieces{0};
#endif
    D3D12MA::Allocator* allocator;
    // Size-segregated pools to bound external fragmentation:
    // [0] medium non-RT (<= 1 MiB, 64 KiB aligned)       -> block / 2 (16 MiB on 8 GB, 32 MiB on 12+ GB)
    // [1] RT / DS targets (<= block)                      -> block     (32 MiB on 8 GB, 64 MiB on 12+ GB)
    // [2] tiny 4 KiB-aligned non-RT (<= 128 KiB)          -> block / 4 (8 MiB on 8 GB, 16 MiB on 12+ GB)
    // [3] large non-RT (1 MiB < size <= 4 MiB)            -> block / 2 (16 MiB on 8 GB, 32 MiB on 12+ GB)
    // [4] xlarge non-RT (> 4 MiB)                       -> block     (32 MiB on 8 GB, 64 MiB on 12+ GB)
    // In compact mode the xlarge pool still covers a full 4K BC7 mip chain (~21 MiB).
    // With larger blocks, non-RT textures above 16 MiB use dedicated heaps.
    D3D12MA::Pool* pools[5];
    UINT64 block;
    // Each pool's heap size, by pool.
    UINT64 sizes[5];
    // The bytes of pieces taken in each heap of the pools, by heap.
    // (LarpCity PR #5691.)
    std::mutex lock;
    struct Held {
        UINT64 taken;
        int pool;
    };
    std::unordered_map<ID3D12Heap*, Held> taken;
    // Under lock, including equal-size replacements and actual destruction
    // after GPU retirement. Rejected trial placements never become pieces.
    UINT64 revision[5] = {};
    std::atomic<UINT64> sparse_scan{0};
};

static const UINT64 MEDIUM_MOST = 1ULL << 20;   // 1 MiB
static const UINT64 LARGE_MOST  = 4ULL << 20;   // 4 MiB
static const UINT64 XLARGE_MOST = 16ULL << 20;  // 16 MiB

static D3D12_HEAP_FLAGS holds(int target) {
    return target ? D3D12_HEAP_FLAG_ALLOW_ONLY_RT_DS_TEXTURES : D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES;
}

// The pool of a non-committed texture: targets apart, then by 4 KiB
// alignment and size.
static constexpr int pool_for(bool target, bool on_small, UINT64 size) {
    if (target) return 1;
    if (on_small) return 2;
    if (size <= MEDIUM_MOST) return 0;
    if (size <= LARGE_MOST) return 3;
    return 4;
}

// Keep the order reported by the card memory summary in sync with placement.
static_assert(pool_for(false, false, MEDIUM_MOST) == 0);
static_assert(pool_for(true, false, MEDIUM_MOST) == 1);
static_assert(pool_for(false, true, 4096) == 2);
static_assert(pool_for(false, false, LARGE_MOST) == 3);
static_assert(pool_for(false, false, LARGE_MOST + 1) == 4);

// A pool's heap size for pools of `block` bytes.
static UINT64 block_for_pool(UINT64 block, int pool) {
    const UINT64 tiny_block = block >= (16ULL << 20) ? (block / 4) : block;
    const UINT64 med_block  = block >= (16ULL << 20) ? (block / 2) : block;
    const UINT64 sizes[5] = { med_block, block, tiny_block, med_block, block };
    return sizes[pool];
}

// A texture's piece, as its private data: the allocator's allocation, and for a piece of a pool's
// heap its count in `Heaps::taken`, given back with the piece. (LarpCity PR #5691.)
struct Piece final : IUnknown {
    std::atomic<ULONG> refs{1};
    Heaps* heaps;
    D3D12MA::Allocation* allocation;
    ID3D12Heap* heap;
    UINT64 size;
    // The pool it is of; -1: a heap of its own.
    int pool;

    Piece(Heaps* h, D3D12MA::Allocation* a, int p) : heaps(h), allocation(a), heap(a->GetHeap()), size(a->GetSize()), pool(p) {
        if (pool >= 0) {
            std::lock_guard<std::mutex> g(heaps->lock);
            growth();
            Heaps::Held& held = heaps->taken[heap];
            held.taken += size;
            held.pool = pool;
            ++heaps->revision[pool];
        }
#ifdef LARP_TEXTURE_INFO_TRIALS
        // Only a private fixture can retire its allocator. Increment
        // after the final throwing operation, before publishing the Piece.
        if (heaps->fixture) heaps->pendingPieces.fetch_add(1, std::memory_order_relaxed);
#endif
    }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** out) override {
        if (IsEqualIID(riid, IID_IUnknown)) {
            *out = static_cast<IUnknown*>(this);
            AddRef();
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs; }
    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG left = --refs;
        if (left == 0) {
            if (pool >= 0) {
                std::lock_guard<std::mutex> g(heaps->lock);
                auto it = heaps->taken.find(heap);
                if (it != heaps->taken.end()) {
                    it->second.taken -= (std::min)(it->second.taken, size);
                    if (it->second.taken == 0) heaps->taken.erase(it);
                    ++heaps->revision[pool];
                }
            }
            allocation->Release();
#ifdef LARP_TEXTURE_INFO_TRIALS
            // A zero byte count precedes the allocator's final block work.
            // This is the last access to the fixture, including on workers.
            if (heaps->fixture) heaps->pendingPieces.fetch_sub(1, std::memory_order_acq_rel);
#endif
            delete this;
        }
        return left;
    }
};

// The piece holding `allocation`, of `pool`; none where it could not be made (its count in
// `Heaps::taken`, or the piece itself, wanted memory there was not), and the allocation is then
// given back, as nothing holds it. Throws nothing.
static Piece* piece_for(Heaps* heaps, D3D12MA::Allocation* allocation, int pool) noexcept {
    try {
        return new Piece(heaps, allocation, pool);
    } catch (...) {
        // A constructor that throws leaves no count behind: the map's growth is the last step.
        allocation->Release();
        return nullptr;
    }
}

// The piece `texture` holds, with a reference; none for a texture not placed here.
static Piece* piece_of(ID3D12Resource* texture) {
    IUnknown* held = nullptr;
    UINT size = sizeof(held);
    if (FAILED(texture->GetPrivateData(PIECE, &size, &held)) || size != sizeof(held) || !held) return nullptr;
    return static_cast<Piece*>(held);
}

// The allocator and its size-segregated pools of heaps.
static HRESULT create(ID3D12Device* device, IDXGIAdapter* adapter, UINT64 block, UINT32 flags, Heaps** heaps) {
    D3D12MA::ALLOCATOR_DESC desc = {};
    desc.pDevice = device;
    desc.pAdapter = adapter;
    // A heap is not zeroed at its making: a piece holds what the texture before it held anyway.
    desc.Flags = D3D12MA::ALLOCATOR_FLAG_DEFAULT_POOLS_NOT_ZEROED;
    Heaps* made = new Heaps();
    made->allocator = nullptr;
    for (D3D12MA::Pool*& pool : made->pools) pool = nullptr;
    made->block = block;
    made->cache = (flags & LARP_D3D12MA_INFO_CACHE) != 0;
#ifdef LARP_TEXTURE_INFO_TRIALS
    if (made->cache) made->trial.init(device, flags);
#endif
    D3D12MA::g_LarpTlsfNarrowSearch.store((flags & LARP_D3D12MA_NARROW_SEARCH) != 0, std::memory_order_relaxed);
    for (int i = 0; i < 5; ++i) made->sizes[i] = block_for_pool(block, i);
    HRESULT hr = D3D12MA::CreateAllocator(&desc, &made->allocator);
#ifdef LARP_TEXTURE_INFO_TRIALS
    if (SUCCEEDED(hr)) {
        made->localTotals = (flags & (LARP_BUDGET_TOTALS | LARP_BUDGET_TRACK)) != 0;
        configure_reads(made->allocator, flags);
    }
#endif
    for (int i = 0; SUCCEEDED(hr) && i < 5; ++i) {
        D3D12MA::POOL_DESC pool = {};
        pool.Flags = D3D12MA_RECOMMENDED_POOL_FLAGS;
        pool.HeapProperties.Type = D3D12_HEAP_TYPE_DEFAULT;
        pool.HeapFlags = holds(i == 1) | D3D12MA_RECOMMENDED_HEAP_FLAGS;
        pool.BlockSize = made->sizes[i];
        hr = made->allocator->CreatePool(&pool, &made->pools[i]);
    }
    if (FAILED(hr)) {
        for (D3D12MA::Pool* pool : made->pools)
            if (pool) pool->Release();
        if (made->allocator) made->allocator->Release();
        delete made;
        return hr;
    }
    *heaps = made;
    return S_OK;
}

extern "C" HRESULT larp_d3d12ma_create(ID3D12Device* device, IDXGIAdapter* adapter, UINT64 block, UINT32 flags, Heaps** heaps) {
    *heaps = nullptr;
    return guarded([&] { return create(device, adapter, block, flags, heaps); });
}

// The most a texture takes at the default alignment for the small alignment to be asked for it.
// The host allows 4 KiB for a texture whose most detailed level is 64 KiB at most, and such a
// texture with all its levels takes under 128 KiB; the device says whether one asked is allowed.
static const UINT64 SMALL_MOST = 128 << 10;

// DirectX-Headers exposes the COM return buffer explicitly on Windows GNU.
static D3D12_RESOURCE_ALLOCATION_INFO ask_device(ID3D12Device* device, const D3D12_RESOURCE_DESC* desc) {
#if defined(_MSC_VER) || !defined(_WIN32)
    return device->GetResourceAllocationInfo(0, 1, desc);
#else
    D3D12_RESOURCE_ALLOCATION_INFO info;
    return *device->GetResourceAllocationInfo(&info, 0, 1, desc);
#endif
}

// What `desc` takes: kept by description with the cache (answers the device refused are not kept).
static D3D12_RESOURCE_ALLOCATION_INFO allocation_info(Heaps* heaps, ID3D12Device* device,
                                                      const D3D12_RESOURCE_DESC* desc) {
    if (!heaps->cache) return ask_device(device, desc);
    const InfoKey key = key_of(desc);
#ifdef LARP_TEXTURE_INFO_TRIALS
    if (heaps->trial.active()) {
        if (heaps->trial.device != device) {
            heaps->trial.stats.note(texture_info::fallback);
            return ask_device(device, desc);
        }
        return heaps->trial.lookup(heaps->infos, heaps->infoLock, key, [&] { return ask_device(device, desc); });
    }
#endif
    {
        std::shared_lock<std::shared_mutex> read(heaps->infoLock);
        auto found = heaps->infos.find(key);
        if (found != heaps->infos.end()) return found->second;
    }
    const D3D12_RESOURCE_ALLOCATION_INFO info = ask_device(device, desc);
    if (info.SizeInBytes == UINT64_MAX) return info;
    try {
        std::unique_lock<std::shared_mutex> write(heaps->infoLock);
        if (heaps->infos.size() >= INFO_KEPT) heaps->infos.clear();
        heaps->infos.emplace(key, info);
    } catch (...) {
        // Not kept: asked again next time.
    }
    return info;
}

// The cache's answer for `desc` against the device's: for the layer's tests.
#ifdef LARP_TEXTURE_INFO_TRIALS
// Rust supplies an output of exactly the reported length. Individual
// process totals are cumulative. A snapshot does not lock the cache.
extern "C" UINT32 larp_texture_info_counts(Heaps* heaps, UINT64* out, UINT32 length) noexcept {
    if (!heaps || !out || length != texture_info::count || !heaps->trial.stats.enabled) return 0;
    for (UINT32 i = 0; i < length; ++i)
        out[i] = heaps->trial.stats.values[i].load(std::memory_order_relaxed);
    return length;
}

// A test-only call with a fresh, isolated metadata cache. No allocator
// or texture is constructed. The device stays owned by the caller.
extern "C" UINT32 larp_texture_info_replay(ID3D12Device* device, UINT32 flags,
        const D3D12_RESOURCE_DESC* desc, D3D12_RESOURCE_ALLOCATION_INFO* results, UINT32 n,
        UINT64* out, UINT32 length) noexcept {
    if (!device || !desc || !results || !out || n == 0 || n > 1024) return 0;
    try {
        Heaps heaps{};
        heaps.cache = true;
        heaps.trial.init(device, flags | texture_info::track_bit);
        for (UINT32 i = 0; i < n; ++i) results[i] = allocation_info(&heaps, device, &desc[i]);
        return larp_texture_info_counts(&heaps, out, length);
    } catch (...) {
        return 0;
    }
}
#endif

extern "C" int larp_d3d12ma_info_key_equal(const D3D12_RESOURCE_DESC* a, const D3D12_RESOURCE_DESC* b) {
    return key_of(a) == key_of(b) ? 1 : 0;
}

// What `desc` takes placed on 4 KiB, where that is allowed and is less than `whole` (what it takes
// at the default alignment): `desc` then names that alignment, as the placed texture's description
// must. Not for a target (the host allows those only the default) nor a texture of several samples.
// A host that cannot place on 4 KiB answers with the default alignment, with a size made larger so
// that it can align the texture itself (vkd3d-proton, where the driver wants more), or with no
// size: each leaves `desc` as it was.
static bool on_4k(Heaps* heaps, ID3D12Device* device, D3D12_RESOURCE_DESC* desc, D3D12_RESOURCE_ALLOCATION_INFO* whole) {
    if (whole->SizeInBytes > SMALL_MOST || desc->Alignment != 0 || desc->SampleDesc.Count != 1 ||
        desc->Layout != D3D12_TEXTURE_LAYOUT_UNKNOWN || desc->Dimension == D3D12_RESOURCE_DIMENSION_BUFFER ||
        (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)))
        return false;
    desc->Alignment = D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT;
    const D3D12_RESOURCE_ALLOCATION_INFO on = allocation_info(heaps, device, desc);
    if (on.SizeInBytes != UINT64_MAX && on.Alignment == D3D12_SMALL_RESOURCE_PLACEMENT_ALIGNMENT &&
        on.SizeInBytes < whole->SizeInBytes) {
        *whole = on;
        return true;
    }
    desc->Alignment = 0;
    return false;
}

// A texture of `desc` in `state` placed at `piece`, which it holds from then on; the piece is given
// back where it cannot be made. (LarpCity PR #5691.)
static HRESULT made_at(Heaps* heaps, ID3D12Device* device, Piece* piece, const D3D12_RESOURCE_DESC* desc,
                       D3D12_RESOURCE_STATES state, ID3D12Resource** texture) {
    (void)heaps;
    *texture = nullptr;
    HRESULT hr = device->CreatePlacedResource(piece->heap, piece->allocation->GetOffset(), desc, state, nullptr,
                                              IID_PPV_ARGS(texture));
    if (SUCCEEDED(hr)) hr = (*texture)->SetPrivateDataInterface(PIECE, piece);
    // The texture holds the piece now; where it does not, this gives the piece back.
    piece->Release();
    if (FAILED(hr) && *texture) {
        (*texture)->Release();
        *texture = nullptr;
    }
    return hr;
}

// M22. Only the separate Rust memory-trial entry below supplies a request.
// Its two return words describe the original pool (plus one) on a no-growth
// failure, and the donor result BEFORE resource creation. The caller counts
// success only after both resource creation and attachment of the Piece.
namespace donor25 {
struct Request {
    bool exchange;
    UINT32* why;
};
enum Result : UINT32 {
    Outside, Observe, Incompatible, NoFit, Busy, NoGap, Error, Reserved, DeviceLost,
    PieceFailed, CreateFailed, AttachFailed
};
constexpr int HOME = 0, DONOR = 3;
constexpr UINT64 TOP = 32ULL << 20, BLOCK = 16ULL << 20;
constexpr UINT64 ALIGNMENT = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;

static constexpr bool size_ok(UINT64 bytes, UINT64 alignment) {
    return bytes > SMALL_MOST && bytes <= MEDIUM_MOST && bytes % ALIGNMENT == 0
        && alignment == ALIGNMENT;
}
static constexpr bool tail(UINT64 used, UINT64 bytes) {
    // Pool 3 normally accepts only sizes strictly over 1 MiB. Even
    // combining ALL its free space cannot fit one at this snapshot.
    return used >= BLOCK - MEDIUM_MOST && used <= BLOCK && bytes != 0 && bytes <= BLOCK - used;
}
static_assert(size_ok(192 << 10, ALIGNMENT) && !size_ok(SMALL_MOST, ALIGNMENT)
    && !size_ok(MEDIUM_MOST + 1, ALIGNMENT) && !size_ok(MEDIUM_MOST, 4096));
static_assert(tail(BLOCK - MEDIUM_MOST, MEDIUM_MOST) && !tail(BLOCK - MEDIUM_MOST - 1, 1)
    && !tail(BLOCK + 1, 1) && !tail(BLOCK - 1, 2) && !tail(0, MEDIUM_MOST));

static bool shape(const D3D12_RESOURCE_DESC& d, const D3D12_RESOURCE_ALLOCATION_INFO& info) {
    return d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.DepthOrArraySize == 1
        && d.SampleDesc.Count == 1 && d.SampleDesc.Quality == 0 && d.Width != 0 && d.Height != 0
        && d.Flags == D3D12_RESOURCE_FLAG_NONE && d.Layout == D3D12_TEXTURE_LAYOUT_UNKNOWN
        && (d.Alignment == 0 || d.Alignment == ALIGNMENT) && size_ok(info.SizeInBytes, info.Alignment);
}

static bool same_pool(const D3D12MA::POOL_DESC& a, const D3D12MA::POOL_DESC& b) {
    const auto& x = a.HeapProperties;
    const auto& y = b.HeapProperties;
    return a.BlockSize == BLOCK && b.BlockSize == BLOCK
        && a.Flags == b.Flags && a.Flags == D3D12MA_RECOMMENDED_POOL_FLAGS
        && a.HeapFlags == b.HeapFlags && a.HeapFlags == (holds(false) | D3D12MA_RECOMMENDED_HEAP_FLAGS)
        && a.MinBlockCount == b.MinBlockCount && a.MaxBlockCount == b.MaxBlockCount
        && a.MinAllocationAlignment == 0 && b.MinAllocationAlignment == 0
        && !a.pProtectedSession && !b.pProtectedSession && a.ResidencyPriority == b.ResidencyPriority
        && x.Type == D3D12_HEAP_TYPE_DEFAULT && y.Type == x.Type
        && x.CPUPageProperty == y.CPUPageProperty && x.MemoryPoolPreference == y.MemoryPoolPreference
        && x.CreationNodeMask == y.CreationNodeMask && x.VisibleNodeMask == y.VisibleNodeMask;
}

static bool lost(HRESULT hr) {
    return hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET
        || hr == DXGI_ERROR_DEVICE_HUNG || hr == DXGI_ERROR_DRIVER_INTERNAL_ERROR;
}

// S_FALSE returns to the original retry. The probe owns no resource, only
// a provisional range. Do not carry Heaps::lock into AllocateMemory,
// Release, GetDeviceRemovedReason, creation or publication.
template<class Allocation, class Ask, class Check, class Removed>
static HRESULT probe(UINT32& result, Allocation*& out, Ask ask, Check check, Removed removed) {
    struct Pending {
        Allocation* p = nullptr;
        ~Pending() { if (p) p->Release(); }
    } held;
    const HRESULT hr = guarded([&] { return ask(&held.p); });
    if (hr == E_OUTOFMEMORY && !held.p) {
        result = NoFit;
        return S_FALSE;
    }
    if (hr != S_OK || !held.p) {
        const HRESULT reason = lost(hr) ? hr : removed();
        if (FAILED(reason)) {
            result = DeviceLost;
            return reason;
        }
        result = Error;
        return S_FALSE;
    }
    result = Error;
    const HRESULT inspected = guarded([&]() -> HRESULT {
        result = check(held.p);
        return S_OK;
    });
    if (FAILED(inspected) || result != Reserved) return S_FALSE;
    out = held.p;
    held.p = nullptr;
    return S_OK;
}

// The provisional range is consumed by make_piece even on failure. Until
// attachment succeeds only the local Piece protects this allocation. Release
// an unattached resource first, then the Piece. Never publish a failed object.
template<class Texture, class MakePiece, class Create, class Attach, class Removed>
static HRESULT install(UINT32& result, Texture** out, MakePiece make_piece, Create create,
                       Attach attach, Removed removed) {
    *out = nullptr;
    Texture* texture = nullptr;
    auto* piece = make_piece();
    HRESULT hr = E_OUTOFMEMORY;
    result = PieceFailed;
    if (piece) {
        result = CreateFailed;
        hr = guarded([&] { return create(piece, &texture); });
        if (hr == S_OK && texture) {
            result = AttachFailed;
            hr = guarded([&] { return attach(texture, piece); });
            if (hr == S_OK) {
                *out = texture;
                piece->Release();
                result = Reserved;
                return S_OK;
            }
        }
        if (texture) texture->Release();
        piece->Release();
    }
    const HRESULT reason = lost(hr) ? hr : removed();
    if (FAILED(reason)) {
        result = DeviceLost;
        return reason;
    }
    return S_FALSE;
}

static HRESULT offer(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* desc,
                     const D3D12_RESOURCE_ALLOCATION_INFO* info, Request& request,
                     D3D12MA::Allocation*& out) {
    if (!shape(*desc, *info)) return S_FALSE;
    auto& result = request.why[1];
    auto* home = heaps->pools[HOME];
    auto* donor = heaps->pools[DONOR];
    if (heaps->block != TOP || heaps->sizes[HOME] != BLOCK || heaps->sizes[DONOR] != BLOCK
        || !home || !donor || home == donor || !same_pool(home->GetDesc(), donor->GetDesc())) {
        result = Incompatible;
        return S_FALSE;
    }
    if (!request.exchange) {
        result = Observe;
        return S_FALSE;
    }
    return probe(result, out, [&](D3D12MA::Allocation** slot) {
        D3D12MA::ALLOCATION_DESC attempt = {};
        attempt.CustomPool = donor;
        attempt.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY |
                        D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE;
        return heaps->allocator->AllocateMemory(&attempt, info, slot);
    }, [&](D3D12MA::Allocation* slot) -> Result {
        auto* heap = slot->GetHeap();
        const UINT64 size = slot->GetSize(), offset = slot->GetOffset();
        if (!heap || size != info->SizeInBytes || offset % ALIGNMENT != 0 || offset > BLOCK - size)
            return Error;
        std::unique_lock<std::mutex> guard(heaps->lock, std::try_to_lock);
        if (!guard.owns_lock()) return Busy;
        const auto at = heaps->taken.find(heap);
        if (at == heaps->taken.end()) return NoGap; // retained empty heap
        if (at->second.pool != DONOR) return Error;
        return tail(at->second.taken, size) ? Reserved : NoGap;
    }, [&]() { return device->GetDeviceRemovedReason(); });
}
}

// Pure test seam for the same predicate and tentative ownership path. No
// device, allocator, global mutation or private resource content is used.
extern "C" UINT32 larp_d3d12ma_donor_selfcheck() noexcept {
    using namespace donor25;
    D3D12_RESOURCE_DESC d = {};
    d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    d.Width = d.Height = 256;
    d.DepthOrArraySize = d.MipLevels = 1;
    d.SampleDesc.Count = 1;
    D3D12_RESOURCE_ALLOCATION_INFO info = {256ULL << 10, ALIGNMENT};
    if (!shape(d,info)) return 1;
    d.SampleDesc.Count = 2;
    if (shape(d,info)) return 2;
    d.SampleDesc.Count = 1;
    d.DepthOrArraySize = 3;
    if (shape(d,info)) return 3;
    d.DepthOrArraySize = 1;
    d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    if (shape(d,info)) return 4;
    D3D12MA::POOL_DESC p = {};
    p.BlockSize = BLOCK;
    p.HeapFlags = holds(false) | D3D12MA_RECOMMENDED_HEAP_FLAGS;
    p.Flags = D3D12MA_RECOMMENDED_POOL_FLAGS;
    p.HeapProperties.Type = D3D12_HEAP_TYPE_DEFAULT;
    if (!same_pool(p,p)) return 5;
    auto q = p;
    q.HeapFlags = holds(true);
    if (same_pool(p,q)) return 6;
    q = p;
    q.HeapProperties.VisibleNodeMask = 1;
    if (same_pool(p,q)) return 7;
    q = p;
    q.BlockSize *= 2;
    if (same_pool(p,q)) return 8;
    struct Mock { int releases = 0; void Release() { ++releases; } };
    struct Case {
        HRESULT ask, removed;
        Result check;
        bool assigns;
        HRESULT answer;
        Result why;
        int checked, loss_queries;
    };
    const Case cases[] = {
        {S_OK,S_OK,Reserved,true,S_OK,Reserved,1,0},
        {E_OUTOFMEMORY,S_OK,Reserved,false,S_FALSE,NoFit,0,0},
        {S_OK,S_OK,Busy,true,S_FALSE,Busy,1,0},
        {S_OK,S_OK,NoGap,true,S_FALSE,NoGap,1,0},
        {S_OK,S_OK,Error,true,S_FALSE,Error,1,0},
        {S_OK,S_OK,Reserved,false,S_FALSE,Error,0,1},
        {E_FAIL,S_OK,Reserved,false,S_FALSE,Error,0,1},
        {E_FAIL,S_OK,Reserved,true,S_FALSE,Error,0,1},
        {DXGI_ERROR_DEVICE_HUNG,S_OK,Reserved,false,DXGI_ERROR_DEVICE_HUNG,DeviceLost,0,0},
        {E_FAIL,DXGI_ERROR_DEVICE_REMOVED,Reserved,true,DXGI_ERROR_DEVICE_REMOVED,DeviceLost,0,1},
    };
    UINT32 id = 9;
    for (const auto& c : cases) {
        Mock slot;
        Mock* answer = nullptr;
        int asked = 0, checked = 0, queried = 0;
        UINT32 result = Outside;
        const HRESULT hr = probe(result, answer,
            [&](Mock** ptr) { ++asked; if (c.assigns) *ptr = &slot; return c.ask; },
            [&](Mock*) { ++checked; return c.check; },
            [&]() { ++queried; return c.removed; });
        if (hr != c.answer || result != c.why || asked != 1 || checked != c.checked ||
            queried != c.loss_queries || (answer != nullptr) != (hr == S_OK) ||
            slot.releases != (c.assigns && hr != S_OK ? 1 : 0)) return id;
        if (answer) answer->Release();
        if (slot.releases != (c.assigns ? 1 : 0)) return id;
        ++id;
    }
    // 2 is the temporary resource, 1 the owner of its allocation. The
    // failed factory has already given the provisional allocation back.
    struct Token {
        int* sequence;
        int code;
        void Release() { *sequence = *sequence * 10 + code; }
    };
    struct Installation {
        bool piece, creates;
        HRESULT create, attach, removed;
        HRESULT expected;
        Result why;
        int sequence, creates_called, attaches_called;
    };
    const Installation last[] = {
        {false,false,E_FAIL,E_FAIL,S_OK,S_FALSE,PieceFailed,1,0,0},
        {true,false,E_FAIL,E_FAIL,S_OK,S_FALSE,CreateFailed,1,1,0},
        {true,true,E_FAIL,E_FAIL,S_OK,S_FALSE,CreateFailed,21,1,0},
        {true,true,S_OK,E_FAIL,S_OK,S_FALSE,AttachFailed,21,1,1},
        {true,true,S_OK,E_FAIL,DXGI_ERROR_DEVICE_REMOVED,DXGI_ERROR_DEVICE_REMOVED,DeviceLost,21,1,1},
        {true,false,DXGI_ERROR_DEVICE_RESET,E_FAIL,S_OK,DXGI_ERROR_DEVICE_RESET,DeviceLost,1,1,0},
        {true,true,S_OK,S_OK,S_OK,S_OK,Reserved,1,1,1}
    };
    for (const auto& test : last) {
        int seq = 0, built = 0, attached = 0;
        Token owner{&seq,1}, texture{&seq,2};
        Token* published = nullptr;
        UINT32 result = Reserved;
        const HRESULT hr = install(result, &published, [&]() -> Token* {
            if (test.piece) return &owner;
            owner.Release();
            return nullptr;
        }, [&](Token*,Token** out) {
            ++built;
            if (test.creates) *out = &texture;
            return test.create;
        }, [&](Token*,Token*) { ++attached; return test.attach; }, [&]() { return test.removed; });
        if (hr != test.expected || result != test.why || seq != test.sequence
            || built != test.creates_called || attached != test.attaches_called
            || (published == &texture) != (hr == S_OK)) return id;
        ++id;
    }
    return 0;
}

// A texture of `desc` in `state`, placed in a piece of `info`'s size and alignment (what the device
// answered for `desc`) of a heap, of the pool of the textures on 4 KiB with `on_small`; `how` as
// `larp_d3d12ma_texture`'s, without the 4.
static HRESULT place(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* desc,
                     const D3D12_RESOURCE_ALLOCATION_INFO* info, bool on_small, D3D12_RESOURCE_STATES state, BOOL grow,
                     ID3D12Resource** texture, UINT32* how, donor25::Request* trial) {
    *texture = nullptr;
    *how = 0;
    const bool target = (desc->Flags & (D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET | D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)) != 0;
    D3D12MA::Allocation* allocation = nullptr;
    HRESULT hr;
    const UINT64 compact_block = 32ULL << 20;
    const UINT64 committed_over = target || heaps->block <= compact_block ? heaps->block : XLARGE_MOST;
    int pool = -1;
    if (info->SizeInBytes > committed_over || desc->SampleDesc.Count > 1) {
        D3D12MA::ALLOCATION_DESC own = {};
        own.HeapType = D3D12_HEAP_TYPE_DEFAULT;
        own.ExtraHeapFlags = holds(target);
        own.Flags = D3D12MA::ALLOCATION_FLAG_COMMITTED;
        hr = heaps->allocator->AllocateMemory(&own, info, &allocation);
        *how = 2;
    } else {
        pool = pool_for(target, on_small, info->SizeInBytes);
        D3D12MA::ALLOCATION_DESC in = {};
        in.CustomPool = heaps->pools[pool];
        in.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY |
                   (grow ? D3D12MA::ALLOCATION_FLAG_NONE : D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE);
        hr = heaps->allocator->AllocateMemory(&in, info, &allocation);
        if (trial && FAILED(hr) && !grow) {
            trial->why[0] = static_cast<UINT32>(pool + 1);
            if (pool == donor25::HOME && !on_small && !target && hr == E_OUTOFMEMORY && !allocation) {
                const HRESULT offered = donor25::offer(heaps, device, desc, info, *trial, allocation);
                if (FAILED(offered)) return offered;
                if (offered == S_OK) {
                    auto* held = allocation;
                    allocation = nullptr;
                    const HRESULT installed = donor25::install(trial->why[1], texture,
                        [&] { return piece_for(heaps, held, donor25::DONOR); },
                        [&](Piece* p, ID3D12Resource** out) {
                            return device->CreatePlacedResource(p->heap, p->allocation->GetOffset(), desc,
                                                                state, nullptr, IID_PPV_ARGS(out));
                        },
                        [](ID3D12Resource* t, Piece* p) { return t->SetPrivateDataInterface(PIECE, p); },
                        [&] { return device->GetDeviceRemovedReason(); });
                    if (installed != S_FALSE) return installed;
                    // Recoverable donor failure. hr is still the original
                    // E_OUTOFMEMORY, pool and in still name the home pool.
                }
            }
        }
        if (FAILED(hr) && !grow) {
            in.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY;
            hr = heaps->allocator->AllocateMemory(&in, info, &allocation);
            *how = 1;
        }
    }
    if (FAILED(hr)) return hr;
    Piece* piece = piece_for(heaps, allocation, pool);
    if (!piece) return E_OUTOFMEMORY;
    return made_at(heaps, device, piece, desc, state, texture);
}

// A texture of `asked` in `state`, placed in a piece of a heap; `bytes` is the piece's size. With
// `grow` its pool may make a heap for it; without, it is placed in the heaps there are, and only
// where none has room is a heap made all the same (`how` 1: the texture is needed). A texture
// larger than a heap gets a heap of its own (`how` 2). `how` has 4 added for a texture placed on
// 4 KiB, and `saved` is what that took less than the default alignment would have. A texture the
// device said it places on 4 KiB and then does not is placed at the default alignment.
static HRESULT texture_placed(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                              D3D12_RESOURCE_STATES state, BOOL grow, ID3D12Resource** texture,
                              UINT64* bytes, UINT32* how, UINT64* saved, donor25::Request* trial = nullptr) {
    D3D12_RESOURCE_DESC desc = *asked;
    const D3D12_RESOURCE_ALLOCATION_INFO whole = allocation_info(heaps, device, &desc);
    if (whole.SizeInBytes == UINT64_MAX) return E_INVALIDARG;
    D3D12_RESOURCE_ALLOCATION_INFO info = whole;
    if (on_4k(heaps, device, &desc, &info)) {
        *bytes = info.SizeInBytes;
        UINT32 small_receipt[2] = {};
        donor25::Request local{false,small_receipt};
        if (SUCCEEDED(place(heaps, device, &desc, &info, true, state, grow, texture, how, trial ? &local : nullptr))) {
            if (trial) {
                trial->why[0] = small_receipt[0];
                trial->why[1] = small_receipt[1];
            }
            *how += 4;
            *saved = whole.SizeInBytes - info.SizeInBytes;
            return S_OK;
        }
        // Drop the local 4 KiB receipt as well as its placement. A
        // default-alignment retry must account only its own result.
        desc.Alignment = 0;
    }
    *bytes = whole.SizeInBytes;
    return place(heaps, device, &desc, &whole, false, state, grow, texture, how, trial);
}

// Rust provides this extra entry point with two writable observation words
// only after the joint and native budget gates have admitted a pressure call.
extern "C" HRESULT larp_d3d12ma_texture_donor(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
        D3D12_RESOURCE_STATES state, int exchange, ID3D12Resource** texture,
        UINT64* bytes, UINT32* how, UINT64* saved, UINT32* why) {
    *texture = nullptr;
    *how = why[0] = why[1] = 0;
    *saved = *bytes = 0;
    donor25::Request trial{exchange == 1, why};
    return guarded([&] {
        return texture_placed(heaps, device, asked, state, FALSE, texture, bytes, how, saved,
                              (exchange == 0 || exchange == 1) ? &trial : nullptr);
    });
}

extern "C" HRESULT larp_d3d12ma_texture(Heaps* heaps, ID3D12Device* device, const D3D12_RESOURCE_DESC* asked,
                                           D3D12_RESOURCE_STATES state, BOOL grow, ID3D12Resource** texture,
                                           UINT64* bytes, UINT32* how, UINT64* saved) {
    *texture = nullptr;
    *how = 0;
    *saved = 0;
    *bytes = 0;
    return guarded([&] { return texture_placed(heaps, device, asked, state, grow, texture, bytes, how, saved); });
}

// The bytes of the allocator's heaps of the card's own memory, and those of them in pieces taken (the
// allocator's own counts; no pass over its heaps).
extern "C" void larp_d3d12ma_bytes(Heaps* heaps, UINT64* all, UINT64* taken) {
    D3D12MA::Budget own = {};
#ifdef LARP_TEXTURE_INFO_TRIALS
    if (heaps->localTotals) heaps->allocator->LarpLocalTotals(own.Stats);
    else
#endif
        heaps->allocator->GetBudget(&own, nullptr);
    *all = own.Stats.BlockBytes;
    *taken = own.Stats.AllocationBytes;
}

#ifdef LARP_TEXTURE_INFO_TRIALS
extern "C" UINT32 larp_texture_budget_counts(Heaps* heaps, UINT64* out, UINT32 length) noexcept {
    return heaps ? heaps->allocator->LarpReadCounts(out, length) : 0;
}

// Exercise the same fixed-size texture pool with one preallocated heap
// and no GPU commands. A miss may not hide a later coalesced range.
extern "C" UINT32 larp_texture_mask_replay(ID3D12Device* device, IDXGIAdapter* adapter,
        UINT32 flags, UINT64* out, UINT32 length) noexcept {
    if (!device || !adapter || !out || length != 11) return 0;
    try {
        struct Release {
            void operator()(D3D12MA::Allocator* p) const { p->Release(); }
            void operator()(D3D12MA::Pool* p) const { p->Release(); }
            void operator()(D3D12MA::Allocation* p) const { p->Release(); }
        };
        D3D12MA::ALLOCATOR_DESC setup = {};
        setup.pDevice = device;
        setup.pAdapter = adapter;
        D3D12MA::Allocator* created = nullptr;
        if (FAILED(D3D12MA::CreateAllocator(&setup, &created)) || !created) return 0;
        std::unique_ptr<D3D12MA::Allocator, Release> owner(created);
        configure_reads(created, flags | LARP_BUDGET_TRACK);
        D3D12MA::POOL_DESC desc = {};
        desc.Flags = D3D12MA_RECOMMENDED_POOL_FLAGS;
        desc.HeapProperties.Type = D3D12_HEAP_TYPE_DEFAULT;
        desc.HeapFlags = holds(false) | D3D12MA_RECOMMENDED_HEAP_FLAGS;
        constexpr UINT64 mb = 1ULL << 20;
        desc.BlockSize = 8 * mb;
        desc.MinBlockCount = desc.MaxBlockCount = 1;
        D3D12MA::Pool* pool = nullptr;
        if (FAILED(created->CreatePool(&desc, &pool)) || !pool) return 0;
        std::unique_ptr<D3D12MA::Pool, Release> live(pool);
        std::unique_ptr<D3D12MA::Allocation, Release> held[9];
        auto take = [&](unsigned slot, UINT64 bytes, bool fits) {
            D3D12MA::ALLOCATION_DESC request = {};
            request.CustomPool = pool;
            request.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY |
                            D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE;
            D3D12_RESOURCE_ALLOCATION_INFO info = {};
            info.SizeInBytes = bytes;
            info.Alignment = D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT;
            D3D12MA::Allocation* next = nullptr;
            const HRESULT hr = created->AllocateMemory(&request, &info, &next);
            held[slot].reset(next);
            if (!fits) return hr == E_OUTOFMEMORY && !next;
            return hr == S_OK && next && next->GetHeap() && next->GetSize() == bytes;
        };
        for (unsigned i = 0; i < 8; ++i)
            if (!take(i, mb, true) || held[i]->GetOffset() != i * mb) return 0;
        if (!take(8, mb, false) || !take(8, mb, false)) return 0;
        for (unsigned i = 0; i < 8; i += 2) held[i].reset();
        if (!take(8, 2 * mb, false) || !take(8, 2 * mb, false)) return 0;
        held[1].reset();
        if (!take(8, 2 * mb, true) || held[8]->GetOffset() > mb ||
            held[8]->GetHeap() != held[3]->GetHeap()) return 0;
        return created->LarpReadCounts(out, length);
    } catch (...) {
        return 0;
    }
}

// The isolated WARP fixture never submits work. Finish releasing all
// private-data references before destroying the test pools and allocator.
extern "C" UINT32 larp_texture_budget_replay(ID3D12Device* device, IDXGIAdapter* adapter,
        UINT32 flags, UINT64* out, UINT32 length) noexcept {
    if (!device || !adapter || !out || length != 6) return 0;
    try {
        Heaps* raw = nullptr;
        if (FAILED(create(device, adapter, 32ULL << 20, flags | LARP_BUDGET_TRACK, &raw)) || !raw) return 0;
        raw->fixture = true;
        auto dispose = [](Heaps* h) {
            // A driver that retains a test resource also retains its Piece.
            // On that failed run keep its owner alive until process exit.
            if (h->pendingPieces.load(std::memory_order_acquire) != 0) return;
            for (auto* pool : h->pools) pool->Release();
            h->allocator->Release();
            delete h;
        };
        std::unique_ptr<Heaps, decltype(dispose)> fixture(raw, dispose);
        D3D12_RESOURCE_DESC desc = {};
        desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        desc.Height = 256;
        desc.DepthOrArraySize = desc.MipLevels = 1;
        desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        desc.SampleDesc.Count = 1;
        auto agrees = [&](bool live) {
            UINT64 blockBytes = 0, allocationBytes = 0;
            larp_d3d12ma_bytes(raw, &blockBytes, &allocationBytes);
            D3D12MA::Budget ref{};
            raw->allocator->GetBudget(&ref, nullptr);
            return blockBytes == ref.Stats.BlockBytes && allocationBytes == ref.Stats.AllocationBytes &&
                   (allocationBytes != 0) == live && allocationBytes <= blockBytes;
        };
        for (UINT i = 0; i < 96; ++i) {
            desc.Width = 256u + (i % 7) * 4;
            ID3D12Resource* texture = nullptr;
            UINT64 bytes = 0, saved = 0;
            UINT32 how = 0;
            const HRESULT hr = larp_d3d12ma_texture(raw, device, &desc, D3D12_RESOURCE_STATE_COMMON,
                i % 2 == 0, &texture, &bytes, &how, &saved);
            auto release = [](ID3D12Resource* r) { r->Release(); };
            std::unique_ptr<ID3D12Resource, decltype(release)> held(texture, release);
            if (FAILED(hr) || !held || !bytes || !agrees(true)) return 0;
            if (raw->pendingPieces.load(std::memory_order_acquire) != 1) return 0;
            held.reset();
            // A driver thread may still be returning the allocation.
            // Never treat a cleared map or a zero byte count as a fence.
            for (unsigned check = 0; raw->pendingPieces.load(std::memory_order_acquire) != 0; ++check) {
                if (check == 200) return 0;
                std::this_thread::sleep_for(std::chrono::milliseconds(1));
            }
            if (!agrees(false)) return 0;
        }
        return larp_texture_budget_counts(raw, out, length);
    } catch (...) {
        return 0;
    }
}
#endif

// Where `texture`'s piece lies: its heap (as a number; 0 for a texture with a heap of its own or not
// placed here), the bytes taken in that heap, and the heap's size. (LarpCity PR #5691.)
extern "C" void larp_d3d12ma_where(Heaps* heaps, ID3D12Resource* texture, UINT64* heap, UINT64* taken, UINT64* size) {
    *heap = 0;
    *taken = 0;
    *size = 0;
    Piece* piece = piece_of(texture);
    if (!piece) return;
    // A lock that cannot be taken answers as for a texture not placed here.
    guarded([&]() -> HRESULT {
        if (piece->pool >= 0) {
            std::lock_guard<std::mutex> g(heaps->lock);
            auto it = heaps->taken.find(piece->heap);
            *heap = reinterpret_cast<UINT64>(piece->heap);
            *taken = it == heaps->taken.end() ? 0 : it->second.taken;
            *size = heaps->sizes[piece->pool];
        }
        return S_OK;
    });
    piece->Release();
}

// Supplemental results for the synchronous texheap calls. Keep their ABI
// intact. Each caller (submission or worker) copies its own snapshot before
// another scan. No resource or allocator pointers escape in the snapshot.
struct SparseStats {
    UINT64 pooled, taken, page;
    UINT64 revisions[64]; // one per returned heap, up to mips::COMPACT_HEAPS
};
static thread_local SparseStats last_sparse;
extern "C" BOOL larp_d3d12ma_sparse_stats(UINT64* pooled, UINT64* taken, UINT64* page, UINT64* revisions, UINT64 count) noexcept {
    if (count > 64) return FALSE;
    *pooled = last_sparse.pooled;
    *taken = last_sparse.taken;
    *page = last_sparse.page;
    std::copy_n(last_sparse.revisions, count, revisions);
    return TRUE;
}

struct PoolSpace {
    UINT64 pooled, taken, elsewhere, revision;
    bool sparse;
    constexpr bool movable() const { return sparse && elsewhere != 0; }
};
static_assert(!PoolSpace{100, 20, 0, 0, true}.movable());
static_assert(!PoolSpace{100, 80, 20, 0, false}.movable());
static_assert(PoolSpace{200, 100, 20, 0, true}.movable());

// The last page can be short. Keep it separate so a permanently blocked
// prefix cannot consume the refusal budget again before the tail is tried.
extern "C" UINT64 larp_d3d12ma_sparse_page(UINT64 scan, UINT64 count, UINT64 cap) noexcept {
    if (!cap || count <= cap) return 0;
    return scan % (1 + (count - 1) / cap);
}

// JamesCicada #1675 and hodenbaer #1580. Only a pool with both a sparse
// source and space in a fuller heap can contribute to the fragmentation
// gate. Empty retained heaps are absent from taken and cannot absorb moves.
extern "C" void larp_d3d12ma_sparse(Heaps* heaps, UINT64 most, UINT64* sparse, UINT64 cap, UINT64* count, UINT64* free) {
    *count = 0;
    *free = 0;
    last_sparse = {};
    guarded([&]() -> HRESULT {
        struct Candidate { UINT64 taken, heap; int pool; };
        std::vector<Candidate> found;
        PoolSpace pools[5] = {};
        {
            std::lock_guard<std::mutex> g(heaps->lock);
            for (const auto& [heap, held] : heaps->taken) {
                if (held.pool == 1) continue; // Targets never move.
                auto& pool = pools[held.pool];
                const UINT64 size = heaps->sizes[held.pool];
                pool.pooled += size;
                pool.taken += held.taken;
                pool.revision = heaps->revision[held.pool];
                if (held.taken * 1000 <= size * most) {
                    growth();
                    found.push_back({held.taken, reinterpret_cast<UINT64>(heap), held.pool});
                    pool.sparse = true;
                } else {
                    pool.elsewhere += size - (std::min)(held.taken, size);
                }
            }
        }
        std::sort(found.begin(), found.end(), [](const Candidate& a, const Candidate& b) {
            return a.taken < b.taken || (a.taken == b.taken && a.heap < b.heap);
        });
        for (const auto& pool : pools) {
            if (!pool.movable()) continue;
            *free += pool.elsewhere;
            last_sparse.pooled += pool.pooled;
            last_sparse.taken += pool.taken;
        }
        // Page only eligible sources. Preserve the diagnostic list when
        // no pool has room (Rust requires nonzero free space to proceed).
        if (*free) {
            found.erase(std::remove_if(found.begin(), found.end(), [&](const Candidate& c) {
                return !pools[c.pool].movable();
            }), found.end());
        }
        if (cap && found.size() > cap) {
            const auto scan = heaps->sparse_scan.fetch_add(1, std::memory_order_relaxed);
            last_sparse.page = larp_d3d12ma_sparse_page(scan, found.size(), cap);
        }
        for (UINT64 i = last_sparse.page * cap; i < found.size() && *count < cap; ++i) {
            const auto& c = found[i];
            if (*count < 64) last_sparse.revisions[*count] = pools[c.pool].revision;
            sparse[(*count)++] = c.heap;
        }
        return S_OK;
    });
}

// Only the two expected allocator outcomes are safe to remember.
// Everything else (including driver OOM during resource creation) retries.
enum class Refusal : UINT32 { Other = 0, NoFit = 1, Rejected = 2 };
static thread_local Refusal last_refusal;
extern "C" UINT32 larp_d3d12ma_last_refusal() noexcept {
    return static_cast<UINT32>(last_refusal);
}

static constexpr bool fuller(UINT64 there, UINT64 here) { return here != 0 && there > here; }
static_assert(!fuller(10, 10) && !fuller(0, 10) && fuller(11, 10));

// A texture like `old` (its description and pool) in `state`, placed in the free space of a heap
// there is that holds more than `old`'s heap holds: no heap is made for it. `old` is left as it is;
// the caller copies it into the new texture and lets it go. Fails (E_FAIL) where there is no such
// place, or `old` was not placed in a pool's heap. (LarpCity PR #5691.)
static HRESULT relocate(Heaps* heaps, ID3D12Device* device, ID3D12Resource* old, D3D12_RESOURCE_STATES state,
                       ID3D12Resource** texture, UINT64* bytes, Refusal& refusal) {
    Piece* from = piece_of(old);
    if (!from) return E_FAIL;
    const int pool = from->pool;
    const bool borrowed = pool == donor25::DONOR && from->size <= MEDIUM_MOST;
    ID3D12Heap* const old_heap = from->heap;
    from->Release();
    if (pool < 0 || pool == 1) return E_FAIL;
#if defined(_MSC_VER) || !defined(_WIN32)
    const D3D12_RESOURCE_DESC desc = old->GetDesc();
#else
    D3D12_RESOURCE_DESC desc;
    old->GetDesc(&desc);
#endif
    const D3D12_RESOURCE_ALLOCATION_INFO info = allocation_info(heaps, device, &desc);
    if (info.SizeInBytes == UINT64_MAX || info.SizeInBytes == 0) return E_FAIL;
    D3D12MA::ALLOCATION_DESC in = {};
    in.CustomPool = heaps->pools[pool];
    in.Flags = D3D12MA::ALLOCATION_FLAG_STRATEGY_MIN_MEMORY | D3D12MA::ALLOCATION_FLAG_NEVER_ALLOCATE;
    D3D12MA::Allocation* allocation = nullptr;
    HRESULT hr = heaps->allocator->AllocateMemory(&in, &info, &allocation);
    if (FAILED(hr)) {
        if (hr == E_OUTOFMEMORY) refusal = Refusal::NoFit; // NEVER_ALLOCATE
        return hr;
    }
    // Only into a heap that holds more than the one it leaves, or the move frees nothing.
    bool denser = false;
    try {
        if (allocation->GetHeap() != old_heap) {
            std::lock_guard<std::mutex> g(heaps->lock);
            auto at = heaps->taken.find(allocation->GetHeap());
            auto was = heaps->taken.find(old_heap);
            const UINT64 there = at == heaps->taken.end() ? 0 : at->second.taken;
            const UINT64 here = was == heaps->taken.end() ? 0 : was->second.taken;
            denser = fuller(there, here);
            // A pool-3 occupant at or under 1 MiB can only be a donor
            // placement. Keep the same spare-space guard on later moves.
            if (borrowed) {
                denser = denser && at != heaps->taken.end() && at->second.pool == pool
                    && donor25::shape(desc, info) && allocation->GetSize() == info.SizeInBytes
                    && donor25::tail(there, info.SizeInBytes);
            }
        }
    } catch (...) {
        // Nothing holds the allocation yet.
        allocation->Release();
        throw;
    }
    if (!denser) {
        refusal = Refusal::Rejected;
        allocation->Release();
        return E_FAIL;
    }
    *bytes = allocation->GetSize();
    Piece* piece = piece_for(heaps, allocation, pool);
    if (!piece) {
        *bytes = 0;
        return E_OUTOFMEMORY;
    }
    return made_at(heaps, device, piece, &desc, state, texture);
}

extern "C" HRESULT larp_d3d12ma_relocate(Heaps* heaps, ID3D12Device* device, ID3D12Resource* old,
                                         D3D12_RESOURCE_STATES state, ID3D12Resource** texture, UINT64* bytes) {
    *texture = nullptr;
    *bytes = 0;
    Refusal refusal = Refusal::Other;
    HRESULT hr = guarded([&] { return relocate(heaps, device, old, state, texture, bytes, refusal); });
    last_refusal = refusal;
    if (FAILED(hr)) *bytes = 0;
    return hr;
}

// The pools' heaps: their count and bytes (a pass over them, for a line said now and then). What
// `larp_d3d12ma_bytes` counts beyond these bytes is in heaps of one texture.
// Also return [block bytes, allocated bytes] for each pool in this same pass.
extern "C" void larp_d3d12ma_blocks(Heaps* heaps, UINT64* count, UINT64* bytes, UINT64 pools[5][2]) {
    static_assert(sizeof(heaps->pools) / sizeof(heaps->pools[0]) == 5);
    *count = 0;
    *bytes = 0;
    for (D3D12MA::Pool* pool : heaps->pools) {
        D3D12MA::Statistics s = {};
        pool->GetStatistics(&s);
        *count += s.BlockCount;
        *bytes += s.BlockBytes;
        (*pools)[0] = s.BlockBytes;
        (*pools)[1] = s.AllocationBytes;
        ++pools;
    }
}
