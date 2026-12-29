# Buffer experiments

These are development controls. The normal search stays selected when the variable is absent, unrecognized or the binary uses the continuation feature. Shared resources, bump placement, shader code and graphics settings stay unchanged. Each comparison starts a new process.

## Reusing local heaps

A request for 1 MiB can fail in a 4 MiB heap containing 3 MiB of live data, a returned 512 KiB and an untouched 512 KiB tail. The two adjacent regions are large enough together. Reusing them requires clearing the entire buffer before its first use. An ordinary fit anywhere in the same pool still wins.

| LARP_COPY_SLAB_SEARCH | Change |
| --- | --- |
| 0 | Control. Search every eligible heap. |
| rank | Skip inferior fits, stop on the first exact fit and avoid rescanning old heaps after publishing a new one. Keep the second search after driver work. |
| bound | Also remember an upper bound on returned run length. A complete miss can lower it. A return must include both coalesced neighbours when raising it. |
| rescue | Use bound normally. Try adjacent space only after growth refusal or failure. Recheck after unlocked driver work. |
| join | Try adjacent space before growth. This can reduce immediate allocation pressure but change future fragmentation and GPU clear traffic. |

Keep copy slabs and slot reuse enabled. The legacy and shared paths bypass this experiment. A join first obtains a working clear source outside the lock, then repeats the search. If that fails, virgin space stays available. The clear source, final COM reference, submission retirement, pool separation and live byte limits all remain required. A failed clear or creation cannot publish a partly initialized resource.

## Checks

Run `cargo test --locked -p larp-gpu --lib ownedslab::tests` and repeat with `--features continuation`. Check the test counts. The new CPU tests include both heap sizes, both producers, a missing or failed zero source, competing allocation during initialization, eligibility, split and coalesced runs, tie order, growth denial, creation failure and a competing return.

On a dedicated D3D12 adapter run the two ignored tests separately, each in a fresh process. Use the ordinary control for `reuse_slot_zero_fill_clears_prior_bytes_on_d3d12` and a development build with `LARP_COPY_SLAB_SEARCH=join` for `joined_slot_clears_both_sides_on_d3d12`. Use `-- --ignored --test-threads=1` after each Cargo filter. Inspect device diagnostics, successful writes, GPU addresses, clear ordering and readback of the full second buffer.

Compare the combined candidate and control first. Then alternate rank, bound, rescue and join with the same control to attribute any difference. Include high churn with small resources, a mix of large and small resources, and tight budgets. Record heap creation, committed fallbacks, peak reserved and live bytes, clear volume, allocation time, memory pressure and [frame time tails and visual checks](performance.md). Inspect NVIDIA RTX and AMD RX 6000 or later, including an 8 GB adapter. Separate synthetic traces from timings. A shorter search alone cannot establish a frame rate or memory improvement.

No shader translation, replacement, driver blob or preparation format changes are intended. A rebuilt executable may invalidate startup manifest identity. Keep compatible caches and compare an equally warmed restart. See [cache checks](shader-cache.md).

## Direct3D 12 tight alignment

A separate trial applies [Microsoft's Tight Alignment](https://microsoft.github.io/DirectX-Specs/d3d/D3D12TightPlacedResourceAlignment.html) to the internal committed buffer that tracks changes to a card copy. A 1 MiB copy uses 288 bytes of tracking data. Its nominal buffer charge drops from 64 KiB to 4 KiB if the device accepts the flag. The allocation is still committed and has its original width. These are granularity calculations. Use DXGI samples to assess actual residency and peak VRAM.

The ordinary local copy paths already round their resource widths to 64 KiB in `shadow.rs`. Applying a flag to those padded descriptions alone would save nothing. This experiment never changes their sizes, the title's data, aliases, shared heaps, reserved resources or shader output.

| LARP_TIGHT_HASH_BUFFERS | Behaviour |
| --- | --- |
| 0 or unset | Original path |
| observe | Probe the active device once. Count eligible creations and cumulative potential padding at powers of two while keeping ordinary allocations. |
| 1 | On a supported native device, try the tight flag when rounding to 4 KiB can reduce padding. |

The continuation build and Wine keep the original path. Require a successful Tier 1 query and confirm the returned width, flags and GPU address alignment. On refusal, stop trying the flag and fall back once if the device is healthy. If it reports removal, suppress subsequent tracking buffer attempts for that device. The existing committed resource accounting uses the returned flags. The projected Windows API uses the SDK's feature value 54 and resource flag 0x400 from [d3d12.h](https://github.com/microsoft/DirectX-Headers/blob/main/include/directx/d3d12.h). No additional runtime files are required by this source change.

Run `cargo test --locked -p larp-gpu --lib host::tight_hashes::tests` with and without the continuation feature. On a supported Windows system, run the ignored `tight_hash_committed_buffer_preserves_every_byte_on_d3d12` test alone with the development switch set to 1. Verify the test process actually loaded a runtime that supports the feature. The test checks flags, GPU addresses and byte-for-byte copies across page boundaries. Separately check normal compute comparison and copy-back, including unchanged and changed pieces. Require identical results, no debug-layer errors and no device removal.

Start with the original control against `bound` plus tight buffers. Separate the two switches and test `rescue` and `join` independently before combining them. Use observe outside scored runs. Record counts of eligible allocations, fallbacks, peak memory, frame time tails and visual checks. An unsupported adapter exercising only the fallback is a compatibility check.

## Reusing a verified pipeline read

By default the file reader validates the entry, then copies its payload to shared storage for the driver call. With `LARP_PIPELINE_BLOB_READ=borrow` in a development build, keep the file's private byte vector alive through the synchronous creation attempt. Only the validated payload goes to the driver. Use the original copy if the payload lacks native word alignment. Queued writes still require shared storage. A damaged entry never reaches the driver. A rejected entry takes the same fresh creation path.

This avoids one payload allocation and copy for a qualifying disk hit. It still reads and validates the whole file. There is no extra resident cache and no change to the entry format, names, headers, driver checks or queued versus disk counters. Keep `LARP_PSO_BIND_HANDOFF` explicitly set for both controls and candidates. Its presence can change continuation eligibility, while its value only changes lock behaviour. The manifest keeps that presence distinct and treats the two values alike. The two memory switches and this read switch leave program identity unchanged.

Run `cargo test --locked -p larp-gpu --lib pipeline::blobs` and `cargo test --locked -p larp-gpu --lib pipeline::manifest`. Repeat with `--features continuation`. Check `cargo test --locked -p larp-gpu --test v072_cache_compat` against the complete staged shader pack. Verify accepted disk reads separately from queued entries and fresh compiles. Compare read times, driver creation times, startup, process peak memory, frame time tails and matched visuals on equal warm restarts. Test forced rejection and damaged files only with isolated fixtures.

## Observing the Direct3D cache

Set `LARP_LOG_D3D12_CACHE=1` only for a native development diagnostic run. The [ID3D12DeviceStatistics interface](https://microsoft.github.io/DirectX-Specs/d3d/D3D12DeviceCacheStatistics.html) is optional. VODKA asks the existing device during pipeline preparation and at startup, render-phase and exit checkpoints. No polling in the draw path, cache registration, shader downloads or changes to the driver. The flag uses the existing runtime-only log prefix.

Read each `D3D12 device cache snapshot` separately. Pipeline and state objects have independent cumulative counts. Never sum checkpoints or combine them with VODKA's disk and writer-queue counters. The device can also create internal pipelines outside the game workload.

- `default_psdb` indicates registration of a default precompiled shader database. Registration alone cannot establish a hit.
- `psdb_hits` counts observed precompiled hits. `other_hits` counts other observed cache hits. `total_missed` and `unknown` remain separate.
- The counters can change during a query. Live checkpoints report raw counts only. After preparation workers and canaries drain, require two consistent readings before deriving hits. Suppress nonzero precompiled hits if the default database is absent, since VODKA attaches no explicit database. Empty, changing or inconsistent groups have no derived hit counts. An unsupported interface or unknown result cannot prove a cache miss.

Run `cargo test --locked -p larp-gpu --lib cache_statistics::tests` and repeat with the continuation feature. On a supporting device run `device_cache_query_observes_real_pipeline_creation` alone with `-- --ignored --test-threads=1`. Require positive creation and inspect the preparation and warm-play logs separately. Keep this diagnostic off for performance scoring. This observes cache use and does not supply a Microsoft Advanced Shader Delivery package.
