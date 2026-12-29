# Buffer experiments

See the [combined Windows checks and hardware comparison](check-experiments.md) for the common control and development settings.

These are development controls. The normal search stays selected when the variable is absent, unrecognized or the binary uses the continuation feature. Shared resources, bump placement, shader code and graphics settings stay unchanged. Each comparison starts a new process.

## Reuse of equal-sized buffers

[ENG-0004](../engineering/lessons.md#eng-0004--2026-12-16--v077-opt-in-ab-screen) reports lower peak VRAM and worse streaming tails with the previous size bins. Activation matters. In this source, `LARP_COPY_SLAB_BINS=1` controls the bump allocator. Ordinary local copies use reusable slots when enabled, bypassing that allocator. Reproduce the older comparison separately with `LARP_COPY_SLAB_REUSE=0` and bins unset versus `1`. Keep all normal graphics settings.

The first model tried enlarging the bump bins on repeated demand. Fewer heap creations came at a cost in peak capacity. Borrowing another bin's untouched tail could also increase later heap creation. The next approach retains slot reuse and the existing separation by producer. It only reduces a *new* heap after observing the same aligned slot size across the entire current pool. It keeps the ordinary number of full slots of that size.

Use a native Windows `compiler-trials` build without continuation, with `LARP_NO_MODS=1`, no joint comparisons and ordinary copy slabs and reuse enabled. Compare these values of `LARP_COPY_SLAB_BINS` with the original, ranked or bounded search. Keep the search fixed within a comparison. Joining a returned hole with a clean tail or rescuing a failed allocation disables this sizing trial.

| Value | Reusable local heaps |
| --- | --- |
| Unset or `1` | Ordinary 4 or 8 MiB capacity |
| `short` | Require at least 128 slot allocations across the current heaps of this producer |
| `long` | Require at least 256 such allocations |
| `tight` | Use the long checks plus sustained demand, a large unused tail and the 4 MiB budget class |

An allocation is counted when the pool assigns a slot. It can still count if a later resource creation or attachment fails. At least two heaps must exist. All must have the same nominal capacity and have less than one requested slot free, including returned bytes. A width change disqualifies that heap even after the different slot returns. Check alignment and use the actual shortened capacity for physical reservations, driver creation, placement, clearing, sweeping and release. Short and long also use physical capacity for admission. All three variants include the omitted part in search ranking so a smaller physical heap cannot jump an equal-occupancy tie. Existing resources keep their original offsets, sizes, lifetime tags and zeroing rules.

For example, a 4 MiB heap holds five slots of 704 KiB with 576 KiB left over. The trial can create a 3,520 KiB heap holding the same five slots. It cannot predict a future switch to smaller requests. Stress that transition at speed, including a return to an old recording and an allocation while another thread creates a heap.

### Evidence and limits

The initial attempt to round every new heap down increased modeled peak memory in 14 of 100 workloads. Requiring uniform earlier heaps cut this to two, both at a size transition. Preserve nominal ordering and wait for sustained use before shortening.

A later simulation used 480 workloads per arm, 1,130,880 requests each, with both heap sizes, three search modes, both producers, returned ranges, missing clear sources, growth refusals, mixed widths and phase changes. The peak proxy counts reserved heap bytes plus aligned live fallbacks. It excludes real driver overhead, references outside the fixture and other device allocations.

| Sizing | Lower peak | Higher peak | Fresh heaps | Committed fallbacks | Shortened heaps |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ordinary | Reference | Reference | 52,303 | 25,031 | 0 |
| Short | 168 | 7 | 52,335 | 25,041 | 4,271 |
| Long | 109 | 0 | 52,299 | 25,032 | 1,642 |

Long still had six workloads with extra heap creation and two with extra fallback allocations. A shorter replay of the workload set also found a peak regression. The model does not establish a consistent memory win or a frame rate result. Keep both options experimental.

Look for `reusable copy slab sizing requested` with an active path, then check `reusable copy slab sizing interval` in the separate diagnostic run. The interval counts published heaps, shortened heaps and total omitted capacity at publication. Omitted capacity is cumulative within the interval and does not measure peak savings. Without actual shortening, report the arm as unexercised. Check driver heap counts, total allocations, committed fallbacks, clear bytes, measured local and shared peaks, p99 and p99.9 during rapid streaming. Compare matched stills and motion on 8 GB and larger adapters before considering defaults. No shader or cache format changes.

### Smaller heaps under a tight budget

The `tight` trial targets repeated growth on the existing 4 MiB budget path. The constraint uses the allocator's budget classification. A card's advertised capacity alone does not select it. Only consider a shorter heap when the following conditions also hold.

- This producer has had one aligned request width since the first eligible allocation, including heaps already swept. The current pool still meets the long trial's checks.
- At least 32 heaps are present, the count is even and this producer has requested at least four times the current pool's nominal slot count over its lifetime. This measures demand, including repeated use of the same slot.
- The new heap would omit at least 512 KiB. Alternating by pool length leaves more ordinary tails available to smaller requests. Removal or concurrent growth can change that pattern.

A width or class change, growth refusal, heap creation failure or the over-budget spare reclamation path closes this trial for that producer until restart. A reservation already in progress keeps its approved size. Continue to use all existing heaps and clear returned slots as before. The other producer keeps its own history. The history adds no driver query or allocation.

Only this variant keeps omitted bytes out of both producers’ growth allowance until their owning reservations drop. The admission tests use nominal growth plus any outstanding omissions. Driver calls and physical memory counters use actual bytes. Failed or redundant creations release their own allowance. This leaves the original placement cap and the optional card-budget check in charge.

A short replay exposed a 6.25 MiB modeled peak increase in `long`. A brief return to small slots came after the earlier mixed heaps had retired. Waiting longer and trying to use saved bytes for smaller replacement heaps each helped some cases and hurt others. The model then compared both modes with ordinary sizing across six stress sets, 8,009,097 requests per mode. Pressure sets repeat the same traces with empty-heap reclamation starting at different times. Counts below are workloads, including those with no actual shortening. Extra counts compare each workload with ordinary sizing.

| Workload set | Cases | Mode | Exercised | Lower peak | Higher peak | Extra heaps | Extra fallbacks |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| Mixed transitions | 432 | long | 328 | 271 | 8 | 54 | 9 |
| Mixed transitions | 432 | tight | 16 | 7 | 0 | 1 | 0 |
| Frequent width changes | 360 | long | 297 | 262 | 5 | 85 | 9 |
| Frequent width changes | 360 | tight | 94 | 61 | 0 | 13 | 0 |
| Changed lifetimes | 576 | long | 483 | 442 | 5 | 162 | 17 |
| Changed lifetimes | 576 | tight | 172 | 104 | 0 | 21 | 3 |
| Early pressure | 432 | long | 358 | 327 | 8 | 276 | 5 |
| Early pressure | 432 | tight | 1 | 1 | 0 | 0 | 0 |
| Late pressure | 432 | long | 358 | 326 | 5 | 275 | 4 |
| Late pressure | 432 | tight | 53 | 39 | 0 | 4 | 0 |
| Shared budget | 720 | long | 597 | 554 | 7 | 454 | 16 |
| Shared budget | 720 | tight | 77 | 61 | 0 | 6 | 2 |

The shared-budget set initially exposed a peak increase of 832 KiB. One producer spent another's savings. Reserving the omitted bytes in the growth calculation changed that replay to a 768 KiB reduction, with the ordinary counts of 97 heap creations and seven fallbacks. The test for 50 heaps checks the decisive admission step. The earlier 480-case comparisons never shortened a heap under this stricter policy.

Across the six sets, the conservative variant gave up many possible savings. It increased the accumulated memory proxy in nine workloads, created extra heaps in 45 and had extra fallbacks in five. These single-threaded synthetic traces guided the design, so they cannot establish a gain on a new workload.

## Returning a reusable buffer

A buffer's final release returns its slot to the heap that allocated it. Finding that heap originally takes a search under the pool lock. A sweep can shift many heaps. Removing an empty heap can also move the last heap into its position.

In a development build with `compiler-trials`, no `continuation`, `LARP_NO_MODS=1` and no joint profile, hold the reusable slab and search settings fixed. Change only `LARP_COPY_SLAB_RETURN`.

| Choice | Lookup on release |
| --- | --- |
| Unset | Scan the current pool for the full heap ID |
| `hint` | Try the position recorded at allocation |
| `cached` | Also try a recent correction for a moved heap. Each pool caches eight positions |
| `tracked` | Store a stable key on each heap. Update the key's position during existing sweeps and removals |

Every shortcut still needs the same full heap ID in the right pool, under the existing lock. A miss always uses the original search. The tracked table keeps one 32-bit word per key, with spare vector capacity. It recycles keys after the heap becomes empty and leaves a heap untracked if table growth fails. The return path never allocates a new key. The ordering of candidate heaps, clears, allocation limits, COM reference lifetime and release outside the lock are unchanged.

For a diagnostic run, check `reusable copy slab returns this interval`. Separate direct hits, cached corrections and scans. A hit means less searching. It does not measure elapsed time or memory savings. Test the initial growth, long sessions, frequent object retirement and level changes. Compare CPU time while holding the lock, stalls, total driver allocations, peak local and shared memory, and a separate visual review. The tracked table adds bookkeeping when a heap moves. Keep it only with an end-to-end improvement. The trial changes no shader or warm-up identity.

Use [the diagnostic counts](check-experiments.md#confirm-the-paths-each-command-uses) to distinguish direct lookups, moved slots and full searches when testing heap sizing together with return hints. Measure peak residency separately.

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

## Reusing CPU-visible video memory

The small-buffer pools can contain a free range released after a fence completed immediately before the untouched end of a slab. For example, with twelve returned units and thirty untouched units, a request for thirty-two fits at the start of the returned range. Searching them separately can miss it. A unit is 1536 bytes. A slab holds 2730 whole units. The last 1024 bytes remain unavailable.

Use native Windows with [GPU upload heap support](https://microsoft.github.io/DirectX-Specs/d3d/D3D12GPUUploadHeaps.html). In an isolated `compiler-trials` run, set `LARP_FED_DIRECT=1`, `LARP_NO_MODS=1` and `LARP_RT=hardware` for both arms. Leave all joint, legacy slab index and band trials unset. Keep the same alias and object settings. Respect a disabled pool and exclude unsupported devices from the comparison. Never force a placement that the original resource and readback checks reject.

| `LARP_DIRECT_SLAB_FIT` | Selection |
| --- | --- |
| Unset | Ordinary allocation |
| `index` | Repeat the ranked size index used by the continuation path |
| `join` | Include the contiguous end of the slab when neither region is sufficient by itself |
| `hint` | Choose the smallest adequate size class inside the original ranked slab |
| `compact` | Combine joining with the size hints |
| `small` | Additionally prefer an exact free run across slabs above the minimum and up to half the maximum request |

For hints, a size class remembers its latest returned address and can recover the last remaining member. Recheck every address and length in the original map. A missing hint falls back to an address search within the same class. The final class includes all runs of at least 48 KiB. Keep the first available span for minimum requests to avoid searching for a better fit among many equal small buffers. Break ties between equally full slabs by id.

The join consumes a whole unused range that ends exactly at the first untouched byte. Only bytes returned after release of their leases and completion of the GPU fence are eligible. Any gap blocks a join. All returned bytes and newly combined bytes pass through the same full zeroing and write-combined memory fence. Unchanged [fence retirement](https://learn.microsoft.com/en-us/windows/win32/direct3d12/fence-based-resource-management) and descriptor leases protect the prior owner. Both GPU upload pools keep their separate resources, original allocation caps and growth checks. No translated shader, cache identity or player default changes.

Use `direct-combined/LARP_DIRECT_SLAB_FIT/index` for a matched indexed reference. Compare the four other choices, including the initial combined setting, on the same work. Check whether a reduction in address scans comes with more failed requests, extra zeros or a higher memory peak. Include small uniform buffers, streaming bursts, delayed retirement and sustained budget pressure. The tested pool can fill up while the adapter still has free memory. Report fallback allocations, VRAM and frame tails separately. A join count cannot establish how many 4 MiB slabs were avoided.

### Check a real joined allocation

Use a fresh hardware test process with the common trial variables above and `LARP_DIRECT_SLAB_FIT=compact`. Run alone on an adapter that supports GPU upload heaps. The stock GPU tests for retirement and descriptor leases must also pass with these settings.

```powershell
cargo test --locked --jobs 2 -p larp-gpu --lib --features compiler-trials -- --exact --ignored --no-capture --test-threads=1 directslab::fit::gpu_checks_the_joined_slice_and_its_neighbour
```

Require one passed test and `GPU_UPLOAD compact placement verified on 32 units with a live neighbour`. This uses a private resource and readback. Check both adapter families independently. The off-device CPU and WARP selection does not count this test.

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

### Reusing file allocations

Compare `LARP_PIPELINE_BLOB_READ=reuse` directly with `borrow`. This trial requires `compiler-trials` without continuation, native Windows, hardware RT, mods disabled and no joint session. Use the same preparation, adapter, driver, worker count and warm cache for each leg. Also compare a separate cold pair. Keep the setting fixed through the whole process.

A reader can take one empty allocation from its size class without waiting. A verified aligned payload keeps that allocation exclusively through the creation attempt. After the last use it can return the allocation, with length zero. The seven size classes top out at 4, 8, 16, 32, 64, 128 and 256 KiB including the header and a byte for EOF. Each can hold at most four spare allocations. Their combined **idle capacity** is limited to 2,080,768 bytes of system memory. Live allocations and allocator overhead are additional. No GPU memory is reserved.

A busy class uses a fresh allocation. Missing or oversized size hints and refused reservations use the regular whole-stream validation. Reject a size mismatch on a bounded read, including short reads, before offering any payload to the driver. Keep the aligned copy fallback, queued writes, error handling, driver retry policy, entry format and warm identity unchanged. Inspect both normal and forced rejection paths during offline preparation and a separate restart.

In diagnostics compare the cumulative `pipeline blobs: read allocation trial` counters at the same checkpoint. `reused` and `fresh` count validated aligned bounded reads. `reused_bytes` includes headers. `bypassed` counts attempts on the whole-stream fallback, even if they subsequently fail. Compare separately with disk acceptances, failure counts, read time, startup time, frame time tails and peak system commit. Reuse alone cannot establish an improvement.

### Separate pending pipeline writes

Use the four modes of `LARP_PIPELINE_BLOB_READ` with the same restrictions as allocation reuse.

| File buffer | Single pending map | Split pending map |
| --- | --- | --- |
| Retain this file only | `borrow` | `striped` |
| Try bounded allocation reuse | `reuse` | `combined` |

In the split case two bytes of the name select one of 128 buckets. Each bucket still matches full names. An empty bucket can answer a miss without taking its lock. A writer holds that lock through the send so that replacements reach the same writer in order. Completion and failed sends release their own byte charge and remove a pending entry only if it still belongs to that job. The writer threads, shared byte budget, maximum shutdown wait, disk index and file format stay the same. Warm entries remain valid.

A split map can retain more empty table capacity. Compare system commit and startup time as well as throughput and slow frames. Check cold and warm preparation, concurrent replacements, a refused blob, play and a separate warm restart. Verify the writer queue drains and the last accepted replacement is readable. In diagnostics, `pipeline blobs: pending map trial` reports cumulative `empty_lookups`, `locks` and `busy` at each checkpoint. The last count means a lock was immediately unavailable. Keep timing runs free of diagnostic counters. Reject a speed claim if output, accepted pipelines, failure counts or cache reuse differ without explanation.

## Observing the Direct3D cache

Set `LARP_LOG_D3D12_CACHE=1` only for a native development diagnostic run. The [ID3D12DeviceStatistics interface](https://microsoft.github.io/DirectX-Specs/d3d/D3D12DeviceCacheStatistics.html) is optional. VODKA asks the existing device during pipeline preparation and at startup, render-phase and exit checkpoints. No polling in the draw path, cache registration, shader downloads or changes to the driver. The flag uses the existing runtime-only log prefix.

Read each `D3D12 device cache snapshot` separately. Pipeline and state objects have independent cumulative counts. Never sum checkpoints or combine them with VODKA's disk and writer-queue counters. The device can also create internal pipelines outside the game workload.

- `default_psdb` indicates registration of a default precompiled shader database. Registration alone cannot establish a hit.
- `psdb_hits` counts observed precompiled hits. `other_hits` counts other observed cache hits. `total_missed` and `unknown` remain separate.
- The counters can change during a query. Live checkpoints report raw counts only. After preparation workers and canaries drain, require two consistent readings before deriving hits. Suppress nonzero precompiled hits if the default database is absent, since VODKA attaches no explicit database. Empty, changing or inconsistent groups have no derived hit counts. An unsupported interface or unknown result cannot prove a cache miss.

Run `cargo test --locked -p larp-gpu --lib cache_statistics::tests` and repeat with the continuation feature. On a supporting device run `device_cache_query_observes_real_pipeline_creation` alone with `-- --ignored --test-threads=1`. Require positive creation and inspect the preparation and warm-play logs separately. Keep this diagnostic off for performance scoring. This observes cache use and does not supply a Microsoft Advanced Shader Delivery package.

Before interpreting a device test, check the loaded D3D12Core version and adapter for that test process. A library test executable does not inherit the application's Agility SDK exports. A missing interface or native feature in that process leaves the packaged application unverified.

## Batched clears on an isolated copy list

The native [Direct3D 12 asynchronous copy API](https://microsoft.github.io/DirectX-Specs/d3d/D3D12AsyncCommands.html) can record disjoint buffer clears as a single `CopyBufferRegions` call. This trial changes only the existing copy-queue path for pending reusable slab clears. It keeps the same permanent source and byte ranges.

Set `LARP_COPY_SLAB_BATCH=observe` for eligible group counts with ordinary commands. Use `native` for the development trial. Unset it or set 0 for the control. The continuation build, Wine, emulation, failed capability or interface queries, mixed command lists, counts outside 4 to 128, repeated destinations and invalid sizes retain the ordinary path. Graphics-queue preludes are unchanged. An eligibility count is not a speed measurement.

The owning resource tags keep every slot disjoint and pinned. Reject a destination equal to the source. No earlier commands are allowed on the copy list. No later command can be appended. The caller immediately executes this one list in a [separate submission](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12commandqueue-executecommandlists), preserving previous waits, destination lifetimes and the later upload boundary. Do not reuse this helper for dependent or aliasing work.

Run `cargo test --locked -p larp-gpu --lib clear_batch::tests` with and without the continuation feature. On a native supporting device, run the ignored `batched_slab_clears_execute_before_readback_and_leave_a_live_pin_untouched` test alone with the native switch. It seeds a heap, requires one real batched dispatch and checks the cleared slots and a neighbouring live allocation. Check device diagnostics and the fallback on unsupported hardware. Compare copy list counts, command recording time, copy queue time and frame tails in matching scenes. Keep observer runs separate.

## Texture paging

The original path checks every outstanding independent fence before writing a descriptor or submitting a list. An optional shared fence can cover a series of requests. [D3D12 specifies ordered signals for successive EnqueueMakeResident requests](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device3-enqueuemakeresident). A writer holds a dedicated lock through driver submission and publication, without holding the paging table during the driver call. Other writers try an independent path immediately.

Use a native Windows `compiler-trials` build without continuation, with `LARP_NO_MODS=1`, no joint test and the ordinary asynchronous texture path. Keep all display and graphics settings unchanged.

| LARP_RESIDENCY_TRACKING | Effect |
| --- | --- |
| unset | Existing per-texture waits and independent fences. |
| probe | Before creating another independent fence, check at most one older entry. After repeated misses skip up to seven attempts. Reuse only an exact completed value. |
| timeline | One ordered stream. Busy, unavailable or exhausted writers use the independent path. |
| split | Two independent ordered streams for overlapping submissions. |
| drain | Also check a stream after 16 consecutive requests without a completion query, before publishing the next request. Release retired resource holds outside both locks. |
| combined | Use drain and apply probe to the independent path. |

A queue needs the newest outstanding value from each stream. A descriptor writer waits for its specific resource. Every successful publication clears the previous tail's queue coverage. Failed waits keep a live fallback fence and remain retryable. Failed residency submissions use resident creation. Device removal is a failed test. No code depends on completion order between streams.

In separate diagnostic runs, confirm the requested policy, available writer count and at least one actual use for each claimed stream. Probe recovery has its own first-use event. Include a serial burst, parallel loading, sparse uploads, descriptor replacement, scene transitions and forced queue failures on isolated test devices. Inspect command ordering and resource lifetime with the debug layer. Compare residency CPU wait time, inclusive gate time, submitted waits and peak pending textures. Do not add CPU wait time to inclusive gate time. Check system and video memory separately because releasing a hold does not prove the underlying texture was freed. Repeat with unchanged visuals on physical adapters. No new shader or pipeline cache identity is required.

### Check queue order on WARP

The combined command runs this test alone. To repeat just this check, use the same Windows worker.

```powershell
cargo test --locked --jobs 2 -p larp-gpu --lib --features compiler-trials -- --exact --ignored --no-capture --test-threads=1 residency::tracking::tests::warp_observes_successive_texture_waits_on_two_queues
```

Expect one passing test and the exact message `WARP texture paging verified on two queues with six waits`. The test uses five resident texture identities and two private fences. It sets completion values on the CPU to control when each part of an upload would finish. It checks the actual queue waits, repeated submissions, descriptor targets, retirement counts and three progress markers on each of the direct and copy queues. A second batch adds a new dependency on just one stream. An unexpected CPU fallback, missing marker, device removal or timeout fails the test.

The software test exercises the queue and bookkeeping code. Real paging latency, the driver's handling of `EnqueueMakeResident`, pressure on an 8 GB card, rendered output and gameplay performance still need separate measurements.
