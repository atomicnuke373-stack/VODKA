// SPDX-License-Identifier: GPL-3.0-or-later
// Included by shim.cpp only in independent compiler trials. InfoKey is the
// ordinary six-word description, including alignment and the sample count and quality.
#pragma once

#include <memory>
#include <utility>

namespace texture_info {
using Info = D3D12_RESOURCE_ALLOCATION_INFO;
using Map = std::unordered_map<InfoKey, Info, InfoKeyHash>;

constexpr UINT32 local_bit = 4, rolling_bit = 8, track_bit = 16;
enum Count : UINT32 {
    query, local_hit, shared_hit, driver, invalid, cleared, stored, replaced, raced, fallback, count
};
static_assert(count == 10);

struct Stats {
    bool enabled = false;
    std::atomic<UINT64> values[count]{};

    Stats() noexcept {
        for (auto& v : values) std::atomic_init(&v, UINT64{0});
    }

    void note(Count n) noexcept {
        if (enabled) values[n].fetch_add(1, std::memory_order_relaxed);
    }
};

// Zero never identifies an owner. Stop assigning local tables if this
// process ever exhausts the serials. No device or resource is kept in TLS.
static UINT64 next_owner() noexcept {
    static std::atomic<UINT64> next{1};
    UINT64 value = next.load(std::memory_order_relaxed);
    while (value != 0) {
        if (next.compare_exchange_weak(value, value + 1, std::memory_order_relaxed)) return value;
    }
    return 0;
}

struct Recent {
    struct Entry { InfoKey key; Info value; };
    struct Pair {
        Entry cells[2];
        unsigned filled;
        unsigned newest;

        bool find(const InfoKey& k, Info& out) noexcept {
            for (unsigned i = 0; i < filled; ++i) {
                if (cells[i].key == k) {
                    out = cells[i].value;
                    newest = i;
                    return true;
                }
            }
            return false;
        }

        void put(const InfoKey& k, Info info) noexcept {
            // A driver call can re-enter this worker. Resolve the owner
            // and the pair afresh when installing the completed answer.
            Info ignored{};
            if (find(k, ignored)) return;
            newest = filled < 2 ? filled++ : newest ^ 1u;
            cells[newest] = {k, info};
        }
    };

    UINT64 owner;
    Pair pairs[16];

    Pair& for_key(UINT64 serial, const InfoKey& k) noexcept {
        if (serial != owner) {
            for (auto& pair : pairs) pair.filled = 0;
            owner = serial;
        }
        return pairs[InfoKeyHash{}(k) % 16];
    }
};

static_assert(sizeof(Recent) <= 2304);
static thread_local Recent recent{};

// Under the cache's exclusive lock. References to unordered_map elements
// survive rehash. Keep no iterators. Remove the victim pointer immediately
// after extraction and take the replacement address only after insertion.
// At every throwing boundary, either the ring is full or the next free
// position is cursor. A failed insert cannot leave a dangling pointer.
template <size_t Capacity>
struct Order {
    static_assert(Capacity > 0 && Capacity <= 16384);
    const InfoKey* slots[Capacity]{};
    size_t cursor = 0;
    UINT32 sequence = 17796341;

    void remember(const InfoKey& k) noexcept {
        slots[cursor] = &k;
        cursor = (cursor + 1) % Capacity;
    }

    void put(Map& cache, const InfoKey& key, const Info& info, Stats& stats) {
        install(cache, key, info, stats, [] {});
    }

    template <class BeforeInsert>
    void install(Map& cache, const InfoKey& key, const Info& info, Stats& stats, BeforeInsert before) {
        if (cache.size() < Capacity) {
            auto added = cache.emplace(key, info);
            if (!added.second) {
                stats.note(raced);
                return;
            }
            remember(added.first->first);
            stats.note(stored);
            return;
        }
        // Do not evict anything when a concurrent miss already filled it.
        if (cache.find(key) != cache.end()) {
            stats.note(raced);
            return;
        }
        // Shuffle the unvisited suffix only. No entry installed this
        // cycle can be displaced again before every old slot has a turn.
        sequence = sequence * 1664525u + 1013904223u;
        const size_t which = cursor + ((sequence >> 12) % (Capacity - cursor));
        const auto victim = cache.find(*slots[which]);
        if (victim == cache.end()) {
            stats.note(fallback);
            return;
        }
        auto node = cache.extract(victim);
        if (which != cursor) slots[which] = slots[cursor];
        slots[cursor] = nullptr;
        node.key() = key;
        node.mapped() = info;
        before();
        auto added = cache.insert(std::move(node));
        if (!added.inserted) {
            stats.note(fallback);
            return;
        }
        remember(added.position->first);
        stats.note(replaced);
    }
};

static_assert(INFO_KEPT == 16384);

struct Trial {
    Stats stats;
    UINT64 owner = 0;
    const ID3D12Device* device = nullptr;
    std::unique_ptr<Order<INFO_KEPT>> order;

    // Called once on the still-private allocator. A refused index leaves
    // the stock eviction rule intact. The allocator retains its device.
    void init(ID3D12Device* origin, UINT32 flags) noexcept {
        stats.enabled = (flags & track_bit) != 0;
        device = origin;
        if (flags & local_bit) {
            owner = next_owner();
            if (!owner) stats.note(fallback);
        }
        if (flags & rolling_bit) {
            order.reset(new (std::nothrow) Order<INFO_KEPT>());
            if (!order) stats.note(fallback);
        }
    }

    bool active() const noexcept { return owner != 0 || order || stats.enabled; }

    void remember(const InfoKey& key, Info info) const noexcept {
        if (owner) recent.for_key(owner, key).put(key, info);
    }

    template <class Ask>
    Info lookup(Map& cache, std::shared_mutex& lock, const InfoKey& key, Ask ask) {
        stats.note(query);
        Info hit{};
        if (owner && recent.for_key(owner, key).find(key, hit)) {
            stats.note(local_hit);
            return hit;
        }
        {
            std::shared_lock<std::shared_mutex> read(lock);
            auto found = cache.find(key);
            if (found != cache.end()) {
                hit = found->second;
                read.unlock();
                stats.note(shared_hit);
                remember(key, hit);
                return hit;
            }
        }
        stats.note(driver);
        const Info answer = ask();
        if (answer.SizeInBytes == UINT64_MAX) {
            stats.note(invalid);
            return answer;
        }
        try {
            std::unique_lock<std::shared_mutex> write(lock);
            if (order) {
                order->put(cache, key, answer, stats);
            } else {
                if (cache.size() >= INFO_KEPT) {
                    cache.clear();
                    stats.note(cleared);
                }
                stats.note(cache.emplace(key, answer).second ? stored : raced);
            }
        } catch (...) {
            stats.note(fallback);
        }
        remember(key, answer);
        return answer;
    }
};

// Native checks use isolated maps. None allocate a resource or consult a
// driver. Exercise the same class and, for a large round, the real cap.
static InfoKey example(UINT64 value) {
    InfoKey key{};
    key.words[2] = value;
    return key;
}

static Info value_for(UINT64 id) {
    Info result{};
    result.SizeInBytes = (id + 1) * 65536;
    result.Alignment = 65536;
    return result;
}

static bool intact(const Map& map, const Order<7>& queue) {
    if (map.size() != 7) return false;
    for (size_t i = 0; i < 7; ++i) {
        const InfoKey* k = queue.slots[i];
        if (!k) return false;
        for (size_t j = 0; j < i; ++j) if (queue.slots[j] == k) return false;
        auto found = map.find(*k);
        if (found == map.end() || &found->first != k ||
            found->second.SizeInBytes != value_for(k->words[2]).SizeInBytes) return false;
    }
    return true;
}

static bool rotation(bool fail) {
    Order<7> queue;
    Map cache;
    Stats stats;
    stats.enabled = true;
    for (UINT64 i = 0; i < 7; ++i) queue.put(cache, example(i), value_for(i), stats);
    for (UINT64 i = 7; i < 7 * 65; ++i) {
        if (i % 7 == 0) cache.rehash((i & 1) ? 191 : 31);
        if (!intact(cache, queue)) return false;
        const InfoKey duplicate = *queue.slots[(queue.cursor + 2) % 7];
        const size_t cursor = queue.cursor;
        queue.put(cache, duplicate, value_for(9000), stats);
        if (queue.cursor != cursor || !intact(cache, queue)) return false;
        if (fail) {
            try {
                queue.install(cache, example(i), value_for(i), stats, [] { throw std::bad_alloc(); });
                return false;
            } catch (const std::bad_alloc&) {
                if (cache.size() != 6 || queue.cursor != cursor || queue.slots[cursor]) return false;
            }
        }
        queue.put(cache, example(i), value_for(i), stats);
        if (!intact(cache, queue)) return false;
        if (i % 7 == 6) {
            for (UINT64 j = i - 6; j <= i; ++j) if (!cache.count(example(j))) return false;
        }
    }
    return stats.values[raced].load() == 448 &&
           stats.values[replaced].load() == (fail ? 0u : 448u);
}

static bool pairs() {
    Recent cache{};
    Info answer{};
    const auto a = example(3);
    InfoKey b{}, c{};
    unsigned found = 0;
    for (UINT64 i = 4; i < 1024 && found < 2; ++i) {
        const auto k = example(i);
        if (&cache.for_key(1, k) != &cache.for_key(1, a)) continue;
        if (found == 0) b = k;
        else c = k;
        ++found;
    }
    if (found != 2) return false;
    auto& pair = cache.for_key(1, a);
    pair.put(a, value_for(1));
    pair.put(b, value_for(2));
    if (!pair.find(a, answer) || answer.SizeInBytes != value_for(1).SizeInBytes) return false;
    pair.put(c, value_for(3));
    if (pair.find(b, answer) || !pair.find(c, answer) || !pair.find(a, answer)) return false;
    if (cache.for_key(2, a).find(a, answer)) return false;
    return !cache.for_key(1, a).find(a, answer);
}

static bool interleave() {
    Map table, other;
    std::shared_mutex lock, another;
    Trial first, next;
    first.init(nullptr, local_bit | rolling_bit | track_bit);
    next.init(nullptr, local_bit | rolling_bit | track_bit);
    if (!first.order || !next.order || !first.owner || !next.owner) return false;
    const auto key = example(77);
    unsigned calls = 0;
    auto ordinary = [&] { ++calls; return value_for(1); };
    auto second = [&] { ++calls; return value_for(2); };
    auto outer = first.lookup(table, lock, key, [&] {
        auto child = first.lookup(table, lock, key, ordinary);
        auto separate = next.lookup(other, another, key, second);
        if (child.SizeInBytes == separate.SizeInBytes) throw std::bad_alloc();
        return ordinary();
    });
    auto again = first.lookup(table, lock, key, ordinary);
    auto separate = next.lookup(other, another, key, second);
    return calls == 3 && table.size() == 1 && other.size() == 1 &&
           outer.SizeInBytes == value_for(1).SizeInBytes && again.SizeInBytes == outer.SizeInBytes &&
           separate.SizeInBytes == value_for(2).SizeInBytes && first.stats.values[raced].load() == 1 &&
           first.stats.values[local_hit].load() == 1 && next.stats.values[shared_hit].load() == 1;
}

static bool bad_answer() {
    Map table;
    std::shared_mutex lock;
    Trial trial;
    trial.init(nullptr, local_bit | rolling_bit | track_bit);
    const auto key = example(42);
    unsigned calls = 0;
    auto ask = [&] {
        Info result = value_for(4);
        if (++calls <= 2) result.SizeInBytes = UINT64_MAX;
        return result;
    };
    for (unsigned i = 0; i < 4; ++i) {
        auto answer = trial.lookup(table, lock, key, ask);
        if (answer.SizeInBytes != (i < 2 ? UINT64_MAX : value_for(4).SizeInBytes)) return false;
    }
    return table.size() == 1 && calls == 3 && trial.stats.values[invalid].load() == 2 &&
           trial.stats.values[local_hit].load() == 1 && trial.stats.values[stored].load() == 1;
}

static bool round() {
    for (auto flags : {track_bit, track_bit | rolling_bit}) {
        Map table;
        std::shared_mutex lock;
        Trial trial;
        trial.init(nullptr, flags);
        for (UINT64 i = 0; i < 2 * INFO_KEPT; ++i) {
            auto k = example(i);
            auto info = trial.lookup(table, lock, k, [&] { return value_for(i); });
            if (info.SizeInBytes != value_for(i).SizeInBytes || table.size() > INFO_KEPT) return false;
        }
        const bool rolling = (flags & rolling_bit) != 0;
        if (trial.stats.values[cleared].load() != (rolling ? 0u : 1u) ||
            trial.stats.values[replaced].load() != (rolling ? INFO_KEPT : 0) ||
            table.size() != INFO_KEPT) return false;
        for (UINT64 i = INFO_KEPT; i < 2 * INFO_KEPT; ++i) {
            auto hit = trial.lookup(table, lock, example(i), [] { return Info{}; });
            if (hit.SizeInBytes != value_for(i).SizeInBytes) return false;
        }
        if (trial.stats.values[shared_hit].load() != INFO_KEPT) return false;
    }
    return true;
}

} // namespace texture_info

extern "C" UINT32 larp_texture_info_test(UINT32 which) noexcept {
    try {
        switch (which) {
            case 1: return texture_info::rotation(false);
            case 2: return texture_info::rotation(true);
            case 3: return texture_info::pairs();
            case 4: return texture_info::interleave();
            case 5: return texture_info::bad_answer();
            case 6: return texture_info::round();
            default: return 0;
        }
    } catch (...) {
        return 0;
    }
}
