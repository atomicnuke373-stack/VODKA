# Frame experiments

See the [combined Windows checks and hardware comparison](check-experiments.md) for the current group of settings and their common control.

These switches are for a Windows development build. Leave them unset in controls. Change one factor for diagnosis, then compare the complete group against the same unchanged control. Never use a diagnostic trace as a scored run.

## Reuse decoded ray-tracing inputs across interleaved geometry

During one recording call, the index and position decoders read fixed source views and write a private buffer. They can share a result when the full GPU source address and every root word match. The existing four recent entries handle adjacent geometry. Aligned addresses or many shapes at one address can repeatedly displace each other from the optional 16 direct slots.

Use the `compiler-trials` feature without `continuation`, native Windows, `LARP_RT=hardware` and `LARP_NO_MODS=1`. Leave joint comparisons, packing and packing counts unset. Select `LARP_RT_DECODE_REUSE` at launch.

| Value | Recording behaviour |
| --- | --- |
| Unset or 0 | Unchanged recording |
| `direct` | Use the original 16 direct slots after the four recent entries. Keep root writes unchanged. |
| `spill` | Keep the direct slots. On a conflicting eviction lazily reserve up to 64 overflow entries per decoder. |
| `adaptive` | Also pause the overflow lookups and inserts for 128 primary misses after 96 consecutive overflow misses. A validated direct hit resumes immediately. |
| `compact` | Predict a tighter GPU allocation with the spill table and reuse its reserved storage during actual recording. See below. |
| `indexed` | Reuse the overflow slot numbers from the compact prediction. |
| `guided` | Also skip stores that no successful lookup can consume during a complete replay. |
| `pooled` | Use guided lookups and retain bounded CPU vector capacity on each recording thread. |

A simple hash replacement lost some direct hits in synthetic comparisons. The overflow design keeps the original direct slot on every eviction. A different hash chooses one backup candidate. Both paths check the complete key and the extent of the prior output and current reservation before use. A failed allocation leaves the direct path working. Storage belongs to this call and decoder only. No data is carried into a refit or another list. In the direct, spill and adaptive comparisons every request advances the original raw cursor, even on hits. GPU barriers, root writes on dispatch, geometry, shaders and ray-tracing quality remain unchanged.

### Compact decoded storage

The compact comparison uses the same collision recovery as spill. It makes one additional pass over the validated geometry before allocation and only requests fewer bytes if that saves at least one 64 KiB page. Both overflow tables are reserved before prediction. The same storage is cleared in place before recording. Keys include the full source address and all root words. A hit at the end of the compact range consumes no more bytes. Every dispatched write is checked against the predicted logical extent, including when an oversized spare is available.

The original raw request determines eligibility for pooling and the initial D3D12 resource state, including the 16 and 32 MiB thresholds. The smaller actual request governs capacity and accounting. Failed preparation, an unsuitable buffer or a lost table falls back to the raw allocation before recording. The first successful selection logs the raw, requested and held sizes. Only the held size reflects the actual backing, and a single allocation cannot establish a reduction in peak VRAM.

Run `cargo test --locked -p larp-gpu --lib --features compiler-trials compact`. Test storage loss, an invalid extent, more than four interleaved views, matching addresses with changed root words, and a final reuse after all reserved output has been written. Compare spill and compact on the same GPU, then repeat under the same low-memory conditions. Inspect peak local and shared memory, CPU recording cost and allocation retries. A full preparation and a warm restart are separate checks.

### Remember the overflow search

In the compact modes the same batch visits indices, then positions in identical order. The forecast and recording both start from empty tables. Patching geometry addresses cannot change the source or the words in a decoder key. Use one private sequence of at most 1,024 one-byte hints per decoder. Each represents an overflow store, a candidate slot or a failed lookup. The four hot entries and sixteen direct slots always follow the ordinary path. Check every candidate against the actual full address, root words and current allocation extent. No source, GPU output address or equality result can authorize a hit from the forecast.

The indexed comparison avoids repeating the slot calculation. The guided comparison walks a complete sequence backwards before recording, retaining the last producer of each successful lookup. A longer sequence must retain **every** producer. A later ordinary lookup can still consume an early store. In that case use the untrimmed prefix and recompute every hash beyond it. A failed hint allocation keeps the full compact calculation. A failed compact reservation still takes the raw path.

In a synthetic replay of 5,000,144 requests across 6,077 eligible batches, 109,080 of 2,120,681 overflow operations needed the slot calculation again. Trimming retained 624,461 of 1,048,335 stores. All 479,381 matching reads agreed with the unhinted reference. A separate collision test forced 151,461 successful reads beyond the prefix. Trimming an incomplete sequence failed at operation index 1,029. The test for this failure keeps an early write live across 1,028 misses.

These are replay counts. The forecast still calculates the original hashes. The extra CPU allocations, recording the hints, reading them and scanning them backwards all have costs. Compare `compact`, `indexed` and `guided` under identical uploads and hit rates. Confirm `RT decoder replay used overflow hints` in a separate diagnostic run, compare dispatches and reuse totals, then check CPU and GPU times with diagnostics off. No shader, cache, startup database or visual setting changes.

### Reuse CPU storage between recordings

Compare `guided` and `pooled` with the same dispatch setting. A recording can borrow two empty 64-entry tables and two empty 1,024-byte hint vectors. When indirect groups are enabled it can also borrow space for up to 256 calls per decoder. Larger eligible groups use their ordinary allocation, with all original commands intact. The small spare remains available on the next request. No GPU resource is retained by this pool.

Each recording thread has one spare for each role. Taking a vector empties that cell before any driver call. Nested work gets a different vector. On return, clear its length, retain only the larger in-limit capacity and release any excess. A subsequent table is filled with empty slots before use. An unavailable thread-local cell or oversized request falls back to ordinary allocation. A failed reservation keeps the original per-stage fallback. The capacity limit on six empty vectors is 28 KiB of element storage per worker on Windows x64, excluding allocator overhead. This is host memory and does not change the GPU allocation policy.

A synthetic comparison with twelve workers made 301,548 requests for temporary vectors, including nested calls. At a 256-call limit 290,632 requests had enough capacity available and 10,916 still needed allocation or growth. A 512-call limit lowered that last count to 8,835 with more idle memory. These are allocation decisions in the model. For a device comparison verify the diagnostic message `RT recording reused CPU vector capacity`, compare the same input keys and output bytes, then measure allocator cost, working set and recording time without diagnostics. Repeat with indirect groups disabled to isolate the tables and hints. Check failed preparation, one large batch between small batches, reentry, worker shutdown and a full restart.

### Checks

- Run `cargo test --locked -p larp-gpu --lib --features compiler-trials joint_rt_tests` and repeat with `joint_gpu::retained`, `joint_gpu::tests` and `decode_pack` filters. Repeat the existing joint and packing tests with `continuation`. Run the pipeline manifest tests with and without the feature.
- Deliberately collide 64-bit addresses and vary each root word separately. Verify that every reused location was written by the matching dispatch, that a fresh recording emits its first dispatch and that the next unrelated output stays at its original offset. Include streaming and late reuse after a long unique prefix.
- In a diagnostic pass check the separate first-reuse and first-recovery messages. Compare decoder dispatch counts, recording cost, RT preparation and downstream GPU time on both repeated and unique geometry. A call that never repeats can pay CPU cost without saving GPU work. No gain is assumed.
- Use matched scenes at native 3440 × 1440 with the same high-quality settings, hardware ray tracing, shadows, no mods, no upscaling and no frame generation. Use separate matched reference, control, candidate frames and motion clips for visual review. Include NVIDIA and AMD cards, including 8 GB devices, with a separate lower-resolution comparison only for constrained cards.
- Keep [the performance protocol](performance.md). Alternate clean control and trial runs with one normal warm-up, report average FPS, lows, p95/p99 frame times and missed 16.67 ms budgets. Also check a separate warm restart. Test the combined group with the [buffer experiments](buffer-experiments.md) and repeat without each factor when it regresses.

### Cache impact

Only recording and the exact runtime switch are involved. No new shader, pipeline description, cache version or binary format is introduced. Compare the same warm cache with preparation and runtime separately. See [shader cache](shader-cache.md).

## Finding pending work on the CPU

The thread submitting a batch can help the translators when they are all busy. It first looks for the smallest pending job. A worker may already have taken that one. Finding a second choice can then involve repeatedly scanning the same locked queue. Sorting a new batch and promoting jobs from it can also allocate temporary storage.

Compare these values of `LARP_THIN_LARGEST_FIRST` in a native Windows build with `compiler-trials`, without continuation, with `LARP_NO_MODS=1` and no joint comparisons. Keep the regular list translator and smallest-job setting enabled.

| Value | Behavior |
| --- | --- |
| Unset or `1` | Existing largest-first scheduling |
| `lookup` | Delay building a queue index until repeated membership checks |
| `rank` | Use local sort keys up to 64 jobs and local ranks and staging slots from 16 through 64 |
| `combined` | Both changes |
| `reuse` | Both changes, stop at the first zero and trim known misses at either end |

The index borrows the current queue or the sorted pending jobs. It uses the first exact pointer match even on hash collisions. A queue lookup needs 8 to 128 queued jobs and at least six pending. It waits for two full scans' worth of checks and at least four later candidates. Smaller and larger inputs use the original search. Never hold a recording lock to index the queue. Never retain an index after removing a job.

Use the same keys, with the original position breaking ties. This preserves copy and compute precedence, worker admission, wake counts, submission order, the fast first claim, and the original memory and completion waits. Each lookup still samples live remaining work. Different scheduling delays can change those samples.

In a synthetic series of 36,000 calls the original search made 25,159,287 pointer comparisons. Delayed lookup made 7,887,410 plus 557,284 indexed entries and 471,222 hash lookups. Counting each of those operations once left 226 calls with more work. They have different costs. This model cannot predict CPU time. In a separate 24,576-batch comparison, sorting and promotion preserved job order and worker wake counts. Test both scattered and clustered queues, many in-flight jobs, streaming pressure, little parallel work and densely repeated keys.

The `reuse` variant also stops the first search at the first zero. Remaining work is unsigned. No later job can beat that sample, including another zero. If the selected job is absent from the locked queue and is the first or last pending entry, the retry omits that one entry. It keeps the same original queue length, threshold for building the index and number of later candidates for every remaining query. All remaining weights are sampled again. A middle miss keeps the complete retry. No result survives a queue mutation.

In a synthetic comparison of 65,536 selection attempts, including empty, repeated, reordered and colliding entries and changing weights between passes, the model chose the same queue positions as `combined`. Initial and retry weight reads fell from 2,902,620 to 2,298,468. Pointer comparisons fell from 21,821,085 to 20,836,677. This counts two operations, excluding the added branches, under an artificial distribution of weights including many zeros. It cannot predict lock duration, CPU time or FPS. Check `QUEUE_WEIGHTS` and `QUEUE_FRONT` or `QUEUE_BACK` separately. Include a route where all weights stay positive.

In a separate diagnostic run check `deferred lists: bounded queue work` for nonzero sort, promotion and search counts. A zero count means that part of the trial has no evidence yet. Compare lock hold time, submission waits, thread usage, average and slow frames with tracing disabled for scoring. Check visual parity and motion with the other experiments held fixed. There is no shader or cache format change.

## Fed snapshot shader

Before the first submission of a list, VODKA snapshots CPU-written parts of the fed buffer into private slots. A dispatch reads the original payload and fills any remaining requested words with zero. The original implementation uses one 64-thread group per aligned snapshot. The first five alternatives retain the run planner, sources, destination slabs, 16-byte table entries, aliasing rules, barrier scopes and lifetime. It never joins two destination slots or changes the data seen by the game.

Use the ordinary `LARP_SNAPSHOT_SCATTER` setting first. The five new values require a native Windows `compiler-trials` build without continuation, `LARP_NO_MODS=1` and no joint comparison.

| Value | Schedule |
| --- | --- |
| Unset or `1` | Original scalar shader |
| `0` | Existing copy path |
| `vector` | One slot per group with four words per active lane |
| `pair` | Two slots per group, 32 lanes each |
| `quad` | Four slots per group, 16 lanes each |
| `balanced` | Four for runs of at least four slots up to 512 bytes each, two for runs of at least two up to 1 KiB each, one otherwise |
| `trimmed` | Same slot widths as balanced, with fewer stripes for short transfers |

In balanced mode the shortest slot determines how many groups share each slot along the second dispatch axis, up to 16. A long slot beside short slots does not multiply work for every short neighbour. The run's end limits partial groups. Use [Load4](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-byteaddressbuffer-load4) and [Store4](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-rwbyteaddressbuffer-store4) only for complete groups of four words. Use individual operations at a source or destination edge. Never read a padding word, extend a write into allocation rounding or read a source for a zero-only slot.

In these five schedules an unaligned, oversized, overly fragmented or short batch uses the existing copy fallback. A failed trial compilation, root or pipeline creation retries the ordinary shader. Keep the normal copy fallback on further failure. This changes a runtime-compiled internal helper in the selected experiment only. It uses the existing FXC compiler and requires no new player download or prepared shader cache format.

### Snapshot checks

A synthetic model covered 423,287 slots across 2,304 batches. Fixed four-slot groups reduced the total number of groups but left a one MiB slot with as many as 4,096 loop iterations per lane. The balanced schedule cut that maximum to 64 on this input and used 250,226 groups against the original 423,287. In 44 batches it used more groups than the original, deliberately splitting long slots. This counts dispatch geometry. Occupancy, divergence, table traffic, compilation and driver scheduling require a real adapter.

For `trimmed`, cap the stripe count at half the rows of the longest slot rounded up, with at least one stripe. This skips repeated table loads for a few extra words. It can turn one loop iteration into two. Using the shortest slot for this cap can turn two into three if a 257-word slot shares a run with a 513-word slot. A fixed budget of one group per slot also made the longest transfer take up to 1,024 iterations. Keep both alternatives out of the trial.

In a separate 4,096-batch model with 743,630 slots, balanced used 436,907 groups. Trimmed used 435,547 and reduced batches exceeding the original group count from 101 to 41. The maximum remained 64 iterations on this input. Compare both modes on uniform medium slots as well as mixed batches. Less parallel work can still cost time.

An in-memory translation of the helper's indexing and memory operations checked 95,025 slots across the five new schedules with short tails, unaligned vector starts, zero-only slots and addresses near the 32-bit limit. It rejected 11 injected errors. Separate shape assertions catch extra work that leaves the same bytes. These checks cannot validate the shader compiler.

Run the [Windows checks](check-experiments.md) including both WARP variants. Each requires the original shader and all five alternatives to compile and execute on direct and compute queues. Compare all payload, padding and guard words of 103 slots per path. Require the exact completion line. Test the production prelude's list replay and cross-queue barriers separately on hardware. Require `vector fed snapshots recorded` with the selected mode in a separate diagnostic run before timing. Check registration of any fallback, CPU recording time, GPU duration, slow-frame tails, geometry, lighting and motion. Leave the ordinary path selected pending repeatable measurements and visual review.

### Mixed snapshot repairs

The ordinary planner rejects an entire batch if one payload needs byte rather than word access. An opt-in `LARP_SNAPSHOT_SCATTER=mixed` trial extends `trimmed` to those batches. The previous five choices keep their existing copy fallback. Use native Windows with hardware ray tracing, mods off and no joint override. Build `compiler-trials` without continuation. The shader code and the contiguous 16-byte table layout are unchanged.

First try the ordinary plan. For a rejected batch, require a single source and a distinct, private destination slab, at least 32 slots and contiguous, nonempty 256-byte multiples. Each source offset and end must fit 32 bits. A zero-only slot needs no source. Admit at most one exception per 16 input slots and eight in all. Keep the original copies for ineligible batches, missing scratch or a failed trial shader. Never use a trial table with the ordinary fallback shader.

An exceptional entry has zero source words and keeps its exact destination and full size. The shader zeros that whole slot. An [enhanced barrier](https://microsoft.github.io/DirectX-Specs/d3d/D3D12EnhancedBarriers.html#sequential-barriers) orders both buffers from compute to copy. Then one [buffer copy](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-copybufferregion) per exception writes only the original payload. Order successive repairs on that slab. The normal post-copy barriers restore visibility for all readers. The shader never loads an incomplete word from the exceptional source. The title list keeps its original references, waits and captured bytes on replay. No extra GPU buffer, prepared shader or persistent cache change is needed.

A scalar model of the shader and exact repairs compared 543,564 slots in 1,707 synthetic mixed batches against a byte copy and zero fill. It matched the requested bytes and surrounding guards. The model skipped another 341 batches outside the contiguous slab constraints. It counted 542,806 fallback copy commands against 1,707 dispatches and 5,437 payload copies. This comparison deliberately selects batches with exceptions. It excludes state changes, barriers, shader and table cost and says nothing about the frequency of eligible batches or frame rate. The thresholds need hardware measurements.

The isolated WARP replay check requires both queue types, enhanced barriers, clean inputs, four exceptions in 64 slots and a fifth exception forcing fallback. After capture it changes the source, poisons the readback and requires all the original bytes and guard values again. The compute child polls a one-shot fence for up to 30 seconds. Failure ends the isolated test process before any pending lists can be released. Exit codes 81, 82, 83 and 84 identify failed signal, timeout, unexpected fence value including device removal, and unwind while in flight. On NVIDIA and AMD check debug-layer output and the [trial counters](check-experiments.md). Require `SS_MIXED`, `SS_COPIES` and `SS_BYTES` in the measured interval before crediting the repair. `SS_CLEAN` alone is insufficient. Compare the same combined trial with `trimmed` and the ordinary setting. Measure CPU submission time, GPU waits, bandwidth, steady and streaming tails with diagnostics off. Inspect matched images and motion separately and verify the warm restart.

### Compact snapshot tables

Use `LARP_SNAPSHOT_SCATTER=chunks` on native Windows with hardware RT, no mods and no joint comparison. Compare it with `mixed` under the same conditions. Both retain the exact byte repairs and the same ownership, replay and barrier rules.

A single large slot can reduce lane packing for its entire run. When there are at least 32 slots in one run, test whether each destination is disjoint, in order and consists of full 256-byte pieces. Keep each source address and the exact count of payload words in an eight-byte record using the low byte of the aligned destination for the count. Each group processes four pieces. Sixteen lanes per piece write every word once. A [two-word load](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-byteaddressbuffer-load2) reads the record. Vector loads require all four source words, including at a piece boundary. Short tails use individual loads. Empty pieces have no source reads. The shader writes no gap between slots.

Uniform 256-byte slots retain the same group count and halve the table size. To split larger slots require at least 25% fewer groups and 25% fewer table bytes. Count pieces during the existing validation walk on aligned batches. Preserve the original table when ineligible, when the helper cannot compile or when a compact upload fails. A rejected byte repair still falls back to the original copies. The extra helper compiles at runtime with the existing compiler. Driver caches may warm for this helper. There is no new dependency, prepared shader format or player setting.

A model of 10,240 single-run inputs with 3,189,284 slots compared uniform, skewed and varied sizes. The selected gate accepted 3,181 batches. Groups fell from 2,130,027 to 1,483,439 and logical table bytes from 51,028,544 to 38,422,152, including unchanged batches. Allowing up to twice as many entries saved another 65,327 groups but added 70,093 more table entries above the original slot counts. These counts omit CPU encoding cost, physical allocation rounding, driver overhead, group occupancy and bandwidth. They cannot predict frame rate.

A separate scalar simulation of the shader covered 2,435,664 slots, 3,943 exact repairs and all 65 possible payload sizes per piece. It checked guard bytes, near-limit source offsets and partial final groups, and detected 20 injected errors. Require actual WARP readback and replay of the compact and wide paths on both queue types. The test also forces the table expansion limit. Verify the [counters](check-experiments.md), debug-layer output, matched images, motion, cold preparation and warm restart separately from timing on both hardware families. Check the time to construct the table as well as GPU duration.

## Finding safe submission boundaries

The CPU prepares lists in order. Sending a closed prefix early allows the GPU to start while the CPU prepares the remainder. The usual planner tries up to four rejected boundaries, even when the same later dependency blocks every one of them.

Set `LARP_SEND_AS_PREPARED_SEARCH` in an independent native Windows trial with hardware RT and no mods. Keep the existing preparation mode, minimum weight, number of groups and queue depth gate fixed in both arms. The existing off mode still bypasses planning. With `LARP_SEND_AS_PREPARED=report`, the whole call remains one submission.

| Choice | Behavior |
| --- | --- |
| Unset | Original search |
| `skip` | Count each proven rejection against the same four positions. Require the original group boundaries. |
| `guarded` | Reuse saved attempts to look farther. Allow at most four actual rejections. Recheck every additional candidate against the entire prefix. |
| `check` | In diagnostics compare both searches against the original. Send the original groups. |
| `linear` | Use one scan per refresh with the `skip` policy. |
| `regions` | Add a bounded directory for repeated single-region queries with `skip`. |
| `regions_guarded` | Use the same directory with `guarded`. |
| `regions_check` | In diagnostics check refresh summaries and both boundary searches. Send the original groups. |

A setup sync or unknown write must stay in the first group. A later list that reads the prefix's writes or overwrites a prefix read remains a blocker until it joins the prefix. Per-copy ranges retain their owners. Only skip through the list causing the conflict. Fold all intervening reads and writes before the next test. Preserve the same-copy refresh exception, duplicate list refusal, ordering locks and texture readback veto. The final readback check runs once for a proposed split. A veto still sends the entire batch under the planning lock.

Keep the original four-position budget if any list has an outstanding close-time fill, a readback object or recorded GPU write ranges. An additional split requires both the new group and the remaining suffix to contain at least one eighth of total preparation weight and one quarter of the minimum batch weight. These weights estimate preparation demand. They cannot predict GPU duration.

Compare two and three groups separately. Start with checking and reporting. Compare [planned boundaries and adjacent sends](check-experiments.md#confirm-paired-copies-and-queue-submissions) in diagnostics. Confirm the number of actual early sends and the distribution of planning time, later waits, queue idle intervals, total submissions, average frame time and slow frames. The reported lead before the last send is an upper bound on overlap. Reject any order violation, dependency warning, unmatched list, submission boundary mismatch, late readback or changed frame. Inspect exposure, particles and streaming during motion. Repeat a warm start separately. This trial changes runtime scheduling only. It leaves shader translation, replacements and PSO keys intact.

### Reducing repeated scans before submission

When a refresh overlaps a write from a different GPU copy, the original summary scans the write list to find a conflict and again to list the overlapping writes. The single pass continues from the first match. It keeps each overlap clipped to the refresh in the original owner order. An exact read still records only a read. Readbacks remain foreign writes.

For the optional directory, each row belongs to one joined address range in the same flight snapshot. Reverse insertion preserves the original enumeration. Only a refresh touching a single joined range can take its chain of owners. Use the flat scan on dense ranges, multi-range queries, inconsistent input or allocation failure. The directory needs at least 96 rows and eight ranges, at most 65,536 of each. Storage requests are at most 768 KiB before allocator overhead and expire before choosing the cuts.

Charge setup only against rows already skipped on successful single-range scans. Use separate runs of `skip`, `linear` and `regions` to distinguish the single pass from the directory. Compare `regions_guarded` to `guarded` separately. In diagnostics `regions_check` compares the exact ordered writes and title writes, sends the original dependencies and uses the original cut decision. A mismatch increments `CUT_MISMATCH` and disqualifies the run.

Read the cumulative `refresh summaries since startup` report. Check that `checked` and `indexed` advance and `mismatch` stays zero. `examined` counts rows in the proposed flat and indexed queries, excluding setup and reference scans. Inspect `built` and the elapsed planning time as well. A busy queue, small batches or very few overlapping writes can leave the directory unused. Retest both sparse and heavily aliased batches, including readbacks, duplicate lists, partial overlaps and restart. Use the same visual review as for the original search. Neither the shader cache nor driver pipeline inputs change.

## Searching pending barriers

Adjacent groups can share a host call only after all waits and overlapping texture changes are accounted for. Searching the growing batch for every incoming texture can revisit the same records many times. A similar scan finds duplicate source buffers before a snapshot. Try `LARP_BARRIER_SEARCH=texture`, `snapshot` or `combined` on native Windows in a `compiler-trials` build without continuation. Use hardware ray tracing with mods off and no joint overrides. Unset the switch for the control. Keep the existing coalescing, mixed barrier, compute and snapshot settings fixed.

Only a pending batch or a single snapshot walk owns a search table. An immutable, previously checked texture prefix can skip its next boundary scan. All newly appended entries still need checking. A split, discard, unknown layout, explicit ordering boundary, prefix constraint or mixed-access hazard retains the original effect. Live and folded lists use the same append and reset operations. Finalized groups contain no lookup storage.

Texture lookup starts with at least 16 queued records and at least 128 possible pairs accumulated across the batch. A common resource with valid rectangles can use an enclosing rectangle to disprove overlap. A possible hit must pass the original subresource test on an actual entry. Ambiguous coordinates, including flattened indices, cannot establish a rectangular bound. Snapshot lookup starts after 16 distinct buffers. Every hash candidate requires full pointer equality. Only first-seen buffers are appended, always in input order. Destination, source and reverse barriers retain their original scopes.

The table stores 128 heads and up to 4,096 links in 16-bit CPU words. Capacity failure or a longer list resumes the flat search. On reset the texture path releases tables with capacity above 1,152 words and always clears their contents. The snapshot path retains no table beyond the walk. This uses no additional GPU storage, new player software, shader change or persistent cache entry. Verify ordinary preparation and a separate warm restart.

A synthetic model of 5,120 lists with 571,031 input records made 255,055 decisions. It covered short walks, long walks, repeated resources, conflicting subresources and deliberately colliding addresses. Across these inputs the ordinary walk examined 31,138,510 record pairs. The final model examined 1,528,014 and also computed 838,698 address hashes. It opened 8,981 tables. A first version using an exclusive-or fold of the two address halves examined 1,783,855 pairs on the adversarial case alone. Changing the mix reduced that case to 148,474. The short case examined the same 13,935 pairs on both sides. These counts describe a simplified input model. They exclude allocation costs, cache effects, other validation and the cost of computing the bounds. No device time or frame rate follows from them.

Run the [focused controls and trial tests](check-experiments.md). With diagnostics enabled, compare the accelerated answer to the reference for each active decision and take the reference. Require a current log, zero discrepancies and observed work in each intended path. Check both queue types, first and last subresources, malformed and overflowing ranges, table growth, reused lists, source aliases, the copy and dispatch variants, and the D3D12 debug layer. Match the submitted groups and the final layouts including their masks, order and prefix. For timing disable diagnostics. Retest both small scenes and busy streams. Compare CPU recording, queue gaps, memory, frame times and lows. Require separate matched stills and motion on both hardware families.

## Finding writers during a card refresh

Use `LARP_CARD_REFRESH_SEARCH` on an independent native Windows hardware RT trial without mods. This is the later command planner. The earlier submission boundary search can stay off for this comparison. Leave the existing decisions about where and when to refresh unchanged.

* `resume` keeps the position of the first foreign write during a flat lookup. The refresh continues there, including that row. It uses the existing owner prefix after the ordinary lookup count.
* `owner` also narrows an indexed lookup if exactly one nonzero owner overlaps the requested range. Validate that like owners are grouped and their ranges are joined before narrowing. Use binary search to keep every matching row of that owner in its original order. A readback, multiple owners, unsupported ordering or an uncertain window retains the full scan.
* `check` in diagnostics compares every proposed sequence with the original and uses the original result. In `card refresh searches since startup`, require `checked` to increase with zero `mismatch`. Inspect `resumed` and the rows avoided before the first match, along with `narrowed` and the number of rows selected by those windows. The counts exclude the reference scan and validation cost.

The trial borrows only the current snapshot. The original owner query still checks every accepted piece. The existing address checks, readback exclusions, pending GPU writes, copy order, stale check and CPU wait decisions remain in place. No extra table, GPU allocation or persistent cache is needed. Compare sparse, highly aliased and readback-heavy workloads, including repeated lists and overlap at the last byte. Check planning time, submission stalls and total frame time as well as matched visuals and the separate warm restart. Disallow a win on a mismatch, unexpected queue ordering or a change in required waits.

## Ray-tracing build waits

The recorder tests each result and scratch range against both sets of earlier ranges. This determines where GPU waits are needed. The CPU trial keeps small lists in order and leaves every barrier decision subject to the same host limit, serial override, level changes, half-open intervals and cross checks. It never moves a build. A destination and scratch address in the same build are checked against earlier rows only.

- Leave `LARP_RT_BUILD_ORDER` unset for the two original trees. The options require a native Windows compiler-trials build without continuation, the hardware RT path, disabled mods and no competing joint or decode test.
- `inline` keeps four intervals per set before moving that set to its tree. This targets small batches, including a four-build host cap. Keep the actual host limit unchanged.
- `runs` also extends exactly touching ends and appends ordered ranges with gaps. After four intervals, a disordered insertion starts a tree. A prefix of more than 16 intervals stays in place and is checked alongside that tree to avoid migrating a long stream on a single late insertion. The batch limit counts separate build destinations even if ranges were joined.
- `borrow` keeps original wait tracking. It uses the recorded generations after publication for barrier resources. A global wait can leave this selection untouched. The first scoped wait keeps the first occurrence of each resource, up to and including the first distinct resource above the limit. VODKA then makes its usual global fallback decision. Additional scratch, staging and input resources still participate in order. No GPU pointer is dereferenced on the CPU.
- `scratch` searches for the first strictly greater address in the same call. It can use the original row if the source was already sorted, reuse the successor of a repeated address, or prove a neighbor in either direction. It recalculates the remaining allocation bound every time. Calls below eight rows and unordered streams after eight consecutive misses use the original search.
- `combined` uses `runs`, `borrow` and `scratch` together. It leaves the driver cap, barrier builder and GPU command stream unchanged.
- Diagnostics-only `check` compares the runs proposal for each row, the destination prefix, scratch successor and clipped range with the originals. It always submits the original decisions. Reject any mismatch and keep that run out of timing. Single-build calls skip the range index but can still use a deferred destination selection.

Compare the same build addresses and wait positions first. Then measure recording time, allocation counts, GPU duration, sustained frame times and tails separately for short, ordered, scattered and overlapping workloads. Keep disordered cases in the comparison because checking two indices can cost more. Inspect matched frames and motion, including reflections, shadows and moving objects. This changes CPU tracking only. It leaves shader inputs, the preparation key and the cached program format intact.

## Command-list close queue

[ENG-0004](../engineering/lessons.md#eng-0004--2026-12-16--v077-opt-in-ab-screen) recorded a slower streaming tail and lower mean frame rate with the older asynchronous close experiment. Check activation first. On this revision the recording worker usually closes the list. An asynchronous close needs eligible work parked for submission. A setting alone cannot prove the prior workload used the same path.

Keep the original recording and submission order. The submitter still finishes maintenance, submits a ticket or closes inline, and joins in reverse before sending. The worker takes from the front. A submitter can win the claim on a ticket that still sits at the back of the queue. Each such ticket retains a native reference and the worker must eventually inspect it. The legacy path also notifies the single worker for every offer, even with work already in the queue.

Use native Windows, `compiler-trials` without continuation, `LARP_NO_MODS=1` and no joint comparison. Keep the carrier policy unchanged across all arms. Start with both switches unset. Then set `LARP_DEFER_CLOSE=1` for **all** rows below. A declined close retains the existing inline path.

| `LARP_ASYNC_CLOSE` | Admission |
| --- | --- |
| Unset | Deferred inline control |
| `1` | Original queue, up to 128 entries |
| `signal` | Original limit and lock, notify only on an empty to nonempty transition |
| `bounded` | Same notification rule, at most eight queued tickets, inline when the lock is busy |
| `reclaim` | Bounded with reuse of an exclusively owned, finished tail ticket |
| `wide` | The same reuse checks and a limit of 24 queued tickets |

Never reuse a queued or running ticket, or one with a reader or a weak observer. Replace all three fields together under the queue lock and release the old native reference outside the lock. Keep one worker, the existing close claim, failure code, result publication, wait and allocator lifetime. A notification is only needed on the transition from empty because the single worker checks that same queue under its wait lock.

A scheduling model with five offers explored 419,192 states across small queue capacities and weak-reference patterns. It rejected five injected faults involving lost wakeups, stale readers, missing completion checks, weak observers and duplicate closes. A separate synthetic workload varied service, record and wake delays, lock conflicts, observation and bursts up to 64 lists. A one-entry queue regressed the slowest batch in 204 of 288 initial workloads, so the next comparison allowed more work in flight.

| Schedule | Notifications | Fresh ticket allocations | Terminal slots reused | Workloads with higher modeled p99 |
| --- | ---: | ---: | ---: | ---: |
| Original asynchronous | 5,184,138 | 5,184,138 | 0 | Reference |
| Signal | 742,484 | 5,182,986 | 0 | 82 |
| Bounded | 785,305 | 3,114,209 | 0 | 397 |
| Reclaim | 784,789 | 3,105,346 | 63,757 | 377 |
| Wide | 748,311 | 4,179,073 | 71,421 | 180 |

Each arm processed the same 5,187,249 synthetic requests in 1,152 workloads of 256 batches, with one completion per request. Queue limits move work inline. A smaller allocation total can therefore include more synchronous work. When notification cost was set to zero in a separate sensitivity check, signal matched the original modeled timing exactly. These are scheduling hypotheses with arbitrary time units. No native API, Windows scheduler, driver or frame time was measured.

In a separate diagnostics run require `command list close worker started`, the expected policy and nonzero `closes a frame`. Check stolen, waited and join time along with `command list close queue interval`. Its interval counts are fresh allocations, notifications, recycled slots, occupied terminal slots with other owners, busy or full refusals and stopped worker refusals. They are independent of the cumulative trial counters. A full queue, failure to create a worker or zero eligible lists must be distinguished from a working asynchronous arm.

Compare high-speed streaming and the same quiet route with the full trial group. Keep the original CPU recording baseline in every set. Measure frame-time tails, memory, scheduler waits and input responsiveness with separate visual and motion checks. Validate repeated slots, cancellation, device errors and reset. No shader or cache format change is required. Leave the new modes opt-in.

## Promoted constant fills

[ENG-0004](../engineering/lessons.md#eng-0004--2026-12-16--v077-opt-in-ab-screen) recorded worse p99 in the 8 GB streaming screen for the earlier cross-epoch constant-buffer setting. The existing path can search upload blocks twice to find a block, and again to exclude partial overlap when classifying a fill. Classification was performed even when reuse was off. The extra work is a candidate cause. The original observation alone cannot identify the cause.

Compare `LARP_CBV_SCRATCH_REUSE` in the independent trial build on native Windows with `LARP_NO_MODS=1`, joint and upload-search comparisons unset. Use the same quality, RT, shadow and resolution controls for every arm.

| Value | What to compare |
| --- | --- |
| Unset | Existing current-epoch cache |
| `1` | Original cross-epoch reuse and checks |
| `local` | A single point search with no cross-epoch eligibility work |
| `checked` | A single search for the first matching block and any partial overlap, keeping the original reuse decisions |
| `repeat` | The same search, admitting only a fresh fill made after observing an older entry for that range |

A block that touches only the end of a request prevents reuse. Keep looking for the first block covering the start. An overflowing range end always declines classification. Keep short-block padding, frame snapshots, GPU writers, descriptor changes and list resets on their existing paths. Only an original deferred CPU fill can be admitted. Recheck ownership, execute-read regions, heap coverage, pieces, pending writes and the current source before returning a cached cross-epoch address.

An in-memory model ran 639,360 requests per configuration. The original enabled path examined 28,237,546 block entries. The checked path examined 17,370,698 and made the same 150,199 cross-epoch reuse decisions. Waiting for repeat demand left 80,963 such decisions. Local matched the disabled path's selections. The model counts entries examined. It excludes the cost of extra comparisons and does not measure contention or frame time.

Require the diagnostic message `promoted constant upload search used` with the expected mode. For actual cross-epoch reuse check `promoted constant fill revalidated`. Check mixed partial overlaps, a later GPU writer, a same-address remap, indirect epoch changes, command-list reset, and submission with different CPU bytes. Run the isolated device test `draw::tests::promoted_constants_after_unrelated_barrier_reuse_cpu_scratch` separately when a D3D12 test device is available. In repeat mode a third clean epoch must use the second fill before a GPU writer forces a miss. The ordinary suite includes the reference cache and pure range tests. It excludes this hardware test.

Compare local with the unset control and checked with the original enabled mode before comparing repeat. Revisit high-speed streaming on the same adapter and check p99, p99.9, hitches per minute, local and shared memory, repeated draws, transforms and lighting in motion. No cache or shader format change is required. Keep all new modes opt-in pending comparable timing and visual results.

### Reuse exact address windows

The CPU can look through the same blocks again for nearby constants. A per-list window remembers either an exact region of the first matching block or a gap ending just before the next allocation. It contains no resource, GPU address, pointer to the storage, copied data or decision to reuse a fill. Independent trial builds reserve up to 120 bytes of inline state per list, including the optional index. The window alone needs no heap allocation.

| `LARP_CBV_SCRATCH_REUSE` | Matched control | Admission rule |
| --- | --- | --- |
| `window_local` | `local` | Only current-epoch reuse |
| `window` | `checked` | Recheck a previous deferred CPU fill |
| `window_repeat` | `repeat` | First require repeat demand |

All three variants leave the current-epoch cache first. For a later search, test the requested extent each time, even for an address inside a remembered gap. Overlapping blocks clip the window to bytes with the same first hit. An append can invalidate a gap. A missed append disables the summary until reset. A cut keeps the original blocks and invalidates their copies as before. A list reset clears the summary.

With at least eight blocks in disjoint ascending or descending order, use the first block's known bounds and then inspect indices 1, 3, 7 and so on before halving the remaining interval. Arbitrary order or overlap uses an ordered walk of the original vector. The earlier midpoint-first model made 12,100 of 399,360 simulated lookups visit more entries than the linear walk. Growing the search from the front and reusing windows removed those extra visits on the same requests.

A larger model used 1,597,440 requests across 12,480 synthetic lists, including partial overlaps, shuffled allocations, gaps, repeated addresses and addresses just outside a block. It visited 19,534,328 vector entries compared with 69,083,230 in the linear search. The longest irregular walk still visited 512 entries. The model excludes metadata work on 1,023,360 appends, comparison and branch cost, and the existing cache lookup. A separate 64-bit model checked 2,593,080 requests including wrapping ends. These are operation counts. Timing and actual allocation order need measurement.

Run diagnostics on the full group with the selected window enabled. Require `promoted constant upload window checked`. The diagnostic checks the proposal against the original single search for every covered lookup. On a mismatch it returns the reference answer and disables the window for that recording. Reject the entire session, even if the error follows the final sample. Confirm the intended admission policy separately. Compare the matched pair in a build without diagnostics, holding every other experiment fixed. Check p99, streaming, stalls on the first constant, rendered geometry and motion on both hardware families. No shader, replacement, cache key or default setting changes.

### Index long irregular lists

Compare `index_local`, `index` and `index_repeat` with `window_local`, `window` and `window_repeat` respectively. They use the same `LARP_CBV_SCRATCH_REUSE` switch, guards and fill decisions. The index is specific to this recording. It never changes block order in the list, stores a copy of the contents or retains a GPU resource.

Only the irregular walk needs more help. After four deep hits, remember up to eight positive windows. An earlier allocation can clip a hit. Later allocations cannot change which earlier block came first. Never retain a gap in the extra slots. After 18 walks reach at least the 64th block of the unindexed suffix, let the next qualifying query sort one group of 64 keys. Grow by at most one more group per lookup, only after another full group was reached. The thresholds bound setup and are provisional.

Search groups in original order and intersect the windows they return. The ends inside each group are cumulative maxima. On a possible overlap inspect that group in its original order. A failed reservation or unsupported length stops further growth and preserves earlier complete groups. Search every remaining block as before. The requested storage is at most 32 KiB of keys and 192 bytes of recent hits per active list, plus the inline state and allocator overhead. Reset releases both arrays.

An immediate sort could spend most of its work on a recording that was about to end. A second simulation that used a threshold still paid setup on short bursts. A stress comparison then tested 1,344 synthetic lists up to 4,096 blocks long with repeated addresses, disordered allocation, changing lengths, gaps and overlaps. For the lookups left to the irregular walk, the window alone visited 44,267,857 entries. Incremental groups visited 21,751,627. Adding recent hits reduced those visits to 16,709,408 plus 282,689 recent-slot inspections. It also copied 260,992 keys, checked 256,914 neighbours and made 1,195,312 sort comparisons in the model. The runtime sort can differ. A separate 64-bit model compared 408,434 requests, including 248 simulated refusals and 113 oversized cases.

The longest cold search can still inspect every block. A separate set of 1,568 lists concentrated on requests around the admission threshold. On 27 lists the new search visits plus copied keys alone exceeded the original visit count. Check short recording bursts, CPU memory, per-list close time and slow frames before interpreting any average. These counts exclude allocation cost and cannot predict CPU time or FPS.

Require `promoted constant upload index searched` or `promoted constant upload recent hit` in a separate diagnostic run to identify which path was used. Continue to reject any window mismatch. Check all three paired controls, including cuts and reset, before comparing the combined settings. No changes to shader programs or disk caches.

## CPU cost of changing root constants

The draw path keeps words for each root parameter separately for graphics and compute. The control searches an append-only vector and finds the exact first and last changed words. Keep the same root validity checks, full writes after a size or signature change, single contiguous write for a partial update and no command on exact equality.

Build with `compiler-trials` and without `continuation`. Set `LARP_NO_MODS=1` and leave joint comparisons unset. Select `LARP_ROOT_CONSTANT_SCAN` before starting the process.

| Value | CPU path |
| --- | --- |
| Unset or 0 | Existing linear lookup and scalar scan |
| `index` | For two or more stored parameters, reuse a checked index in the existing 16-byte slot. Fall back to a search and repair a stale index. |
| `groups` | For eight or more words, compare four integers at a time. Use SSE2 where compiled in on x86-64, otherwise use scalar masks. |
| `both` | Use both changes on the same draw or dispatch. |

The grouped scan handles a dense replacement immediately if both endpoints changed. For sparse changes, find the nonzero masks at the edges and include any remainder of one to three words. The CPU never performs a floating-point comparison. Full 32-bit payloads are significant. The index stays separate from descriptor handles and does not assert that a root value is valid. Existing observers and ambiguous-parameter checks still inspect the canonical vector.

Run `cargo test --locked -p larp-gpu --lib --features compiler-trials constant_scan`. Check the existing padding, root, shift, and manifest tests with this feature and with `continuation`. Check a default build too. Include repeated identical data, dense and sparse changes, missing roots, signature resets, single-word overrides, both bind points, widths around 32 words, stale indices and out-of-range parameters. Verify exact command counts and updated words before comparing recording time. Test the pair with and without the decode and buffer changes above. No new dependency, shader or cached pipeline input is required.

## Inspect slow frames with Intel PresentMon

Use the optional [PresentMon console](https://github.com/GameTechDev/PresentMon/blob/v2.6.1/README-ConsoleApplication.md) during a separate diagnostic run. This importer targets the 2.6.1 console's default and `--v2_metrics` formats. It adds no service, library or capture to the game. Node.js is needed only for this offline analysis.

1. Prefer one known process, a single swap chain and a completed steady-state window. Keep frame generation disabled and verify it from the actual configuration. In the console use `--process_id` with the process ID, `--qpc_time_ms --track_frame_type`, and `--output_file` with a private CSV destination. Keep display and GPU tracking enabled and retain dropped frames. Leave existing trace sessions alone.
2. After capture closes, run `node scripts/presentmon.mjs recording.csv`. For raw `CPUStartQPC` only, insert `--qpc-hz` and the known performance-counter frequency of the recording machine before the file. Keep the raw CSV and diagnostics local.
3. Look at the slowest row and its neighbours, the on-budget and late-frame CPU and GPU distributions, p95/p99, the mean duration of the slowest 1% converted to FPS, and adjacent frame-time changes. Check traces of queue and thread activity around the same event. Test one repair, retest the group, then confirm with separate capture-free runs.

The calculation uses `MsBetweenAppStart` or `FrameTime` in milliseconds. It divides the number of intervals by their total duration. The slowest 1% count rounds up. Percentiles use the nearest ranked sample as in `scripts/frame_report.py`. Over-budget counts use the reported times. Values within 0.0001 ms of 60 Hz are also counted separately for rounding sensitivity. Zero GPU time gives no evidence of GPU headroom. Work and waits can overlap and cannot be added across devices. A busy interval alone does not establish a bottleneck.

Reject mixed identities, missing swap-chain identification, gaps, unknown or generated frame labels and invalid metrics. Retain rows with a missing display measurement. The current format reports time **until** display, while the older format reports **duration** on screen. These can disagree. The [CSV writer](https://github.com/GameTechDev/PresentMon/blob/v2.6.1/PresentMon/CsvOutput.cpp) may label an unclassified or repeated frame as an application frame. This report is diagnostic only. It cannot establish native rendering, physical scanout, visual parity or release readiness.

### Which slow pipeline calls overlap a late frame?

Run this check separately from timing and visual comparisons. Use the same native graphics path and a private Windows build with both `compiler-trials` and `diagnostics`, without `continuation` or joint overrides. Start a clean gameplay process with `LARP_NO_MODS=1`, `LARP_LOG_TRIAL_COUNTS=1` and `LARP_PSO_BIND_TRACE_US=500`. Keep the guard and prebind choices fixed. The diagnostic adds four clock readings to a traced switch. It does not change a pipeline selection, root signature, shader, disk cache or user setting.

Use the [PresentMon console](https://github.com/GameTechDev/PresentMon/blob/v2.6.1/README-ConsoleApplication.md) as above with **`--qpc_time`** for raw `CPUStartQPC` ticks. Stop the capture and allow another gameplay report to finish before closing the game normally. Keep one complete private log and its matching CSV local. A bind clock header contains the process ID, frequency, origin and threshold. These details identify the capture and must not be published.

```powershell
node scripts/presentmon.mjs --bind-windows diagnostic.log recording.csv
```

Use one process and one swap chain. The console accepts a completed CSV up to 32 MiB and a completed UTF-8 log up to 64 MiB with at most 65,536 timed events. The log needs a clock header, a contiguous set of unique event numbers and a play checkpoint beyond the last frame start. Parallel events can arrive out of order. A logger loss notice, missing records, malformed windows and mismatched clocks invalidate the report.

The report compares adjacent frame starts. The last CSV row supplies the final boundary. In each group the reader counts a tick only once even if multiple workers were in the same interval. `simultaneousMs` is the part covered by multiple workers. `insideApiMs` includes the two readings around the existing driver timer. `contendedBeforeApiMs` covers the portion before the call when the guard reported contention. It includes other CPU work. First calls, repeats, compute work and variants can overlap. Never add these categories together.

- Compare `unprimedBaseFirstMs` with `repeatApiMs` and `variantApiMs` on the slowest one percent. A concentration in unprimed first calls warrants checking the [first-use experiment](#first-use-of-unrelated-pipelines) in separate runs.
- Check `late45` and `late60`. The reader uses the actual counter frequency for each boundary. The lower and upper totals contract or expand each observed window by [one tick at each edge](https://learn.microsoft.com/en-us/windows/win32/sysinfo/acquiring-high-resolution-time-stamps) for cross-thread ambiguity.
- `stillLateRemovingAllOverlap` subtracts the expanded union of recorded windows, including waits. `stillLateRemovingApi` subtracts only the nominal union of API intervals. Both are hypothetical. Parallel CPU work, outstanding GPU work and intervals below the trace threshold can dominate these frames.
- A clean report does not prove the timing log captured every bind or that a worker delayed presentation. Repeat with tracing and counters off for a performance claim. Compare frame-time tails and inspect separate matched images and motion recordings.

### Separate isolated hitches from sustained frame cost

Read `budgetScenarios.fps45` and `budgetScenarios.fps60` separately. The original interval statistics always keep every row. The scenarios use the reported decimal values, preserve the frame count and change no renderer settings. They answer a narrow question. If selected slow intervals were shortened exactly to the target budget, would the average meet that target?

- `requiredMeanReductionMs` is the total positive gap to the target mean, divided by **all** intervals. `requiredTimeReductionPercent` divides the gap by elapsed time. Already-fast intervals offset slow ones for the average.
- `minimumFramesReducedToBudget` starts with the slowest interval and continues until the gap is closed. This is the smallest count under the stated assumption that no repair shortens an interval below the target duration. The count can be zero with a poor tail.
- `slowestOnePercentToBudget` and `hitches50MsToBudget` are independent scenarios. The former selects the longest 1% rounded up. The latter selects all intervals at least 50 ms long. In either case leave faster intervals alone. Never add the results because the sets overlap.
- If both scenarios leave a large gap, investigate work repeated across ordinary frames as well as stalls. If the hitch scenario closes it, inspect those events and their neighbours on an independent capture. Check the absolute gap, the rounding-sensitive count and the tails before inferring anything from a boundary.

For example, 100 synthetic intervals of 20 ms each require a 3.333333 ms average reduction for 60 FPS. Clipping the single slowest interval to budget still leaves 3.3 ms per frame. A sequence of 99 intervals of 15 ms and one of 200 ms has a 0.183333 ms average gap. Changing just the longest interval to budget covers that gap. These calculations give no measured speedup. A change can affect adjacent frames, CPU and GPU overlap, and timing elsewhere in the scene.

Run `node --test scripts/tests/presentmon.test.mjs`. Use synthetic fixtures in the repository. Reports contain no file names, process identities, swap-chain addresses or absolute timestamps.

## Streaming decoded blocks

Run `LARP_INFLATE_REUSE` in a development build without `continuation`, with `LARP_NO_MODS=1` and joint comparisons unset. Keep the same cache budget, pressure controls, store and codec. The experiment has no effect on shader or persistent storage formats.

- `entries` uses one map entry when admitting a block that fits without eviction. It also takes the second-chance flag and removes a cold entry through the same lookup. Check duplicates before any eviction. When pressure reduces the budget, use the original entry handling.
- `spares` stops at the first exact capacity while preserving first-smallest fit and order otherwise. Do not lock a worker's spare pool to return an empty list.
- `both` combines those paths. Unset or 0 keeps the ordinary path.
- `workers` adds a nonblocking transfer of empty storage for file requests of at least 128 KiB. `workers64` tries the same at 64 KiB. Both bypass local spare searches above the existing 1 MiB limit.
- `scratch` sends a fresh private output allocation directly to the existing verified libdeflate path for uncached zlib and zlib before BCPack. Keep warm buffers, zero-length outputs, ordinary reads, cache admission, destination writes and replay behavior unchanged.
- `combined` adds this option to `both`.

The worker comparison checks local storage first. An exact size hint can point to a different worker through a weak reference. Each of the 64 slots holds at most one hint and owns no buffers. Try each lock once and release the hint lock before reaching the donor. Only take a cleared vector with exactly the requested capacity. Preserve the last spare on each worker, the existing queue limits and eviction order. A stale hint, busy lock, ended worker or missing match takes the ordinary allocation path. Check the release generation and pressure again under the donor lock. Drop a removed spare if that check changes at handoff. Each request still decodes its own source unless the independent verified peer path applies.

Compare idle workers, repeated sizes on alternating workers, unrelated sizes, a pressure sweep and an archive with mostly oversized blocks. Check short output, corrupt input and partial final blocks. Record actual allocation calls, peak committed bytes, lock contention, decompression cost and frame-time tails. The size hints can add work on misses. Keep the existing control until matched timing and visual checks pass. Shader and disk cache formats stay unchanged.

Keep the original allocation and retry limit. A short libdeflate decode fills only the remaining private space with zeros for future reuse. If the worker has no libdeflate decoder, zlib-rs gets initialized storage. Only the verified prefix can reach a successful consumer. On corruption, uncached records still own their original compressed source for recovery. A failed intermediate still stops before BCPack. Retain at most 8 MiB of idle scratch per worker. A single active request can exceed this limit.

Require `libdeflate filled fresh streaming scratch` in a diagnostic run to confirm an eligible success. Check the ordinary zlib-rs fallback separately with `LARP_INFLATE=zlib`. No additional codec or player installation is needed.

A synthetic scratch-pool comparison exercised 192,000 requests across four input sets. It included short outputs, overlapping stages, 2,330 simulated reserve failures and 11,684 stream failures. The two versions made the same retention and retry decisions, peaking at 8 MiB idle per worker. The model took the fresh path 17,568 times. Extending it to partially initialized vectors sometimes increased zeroing. These counts describe deliberately mixed inputs, including large intermediates. Actual frequency, CPU time and frame-time impact require measurement.

Run [the combined checks](check-experiments.md) and `cargo test --locked -p larp-hle --lib modules::dstorage::` with and without `continuation`. Check full shards, active copies, simultaneous requests, short decoded prefixes, allocation failures, pressure release and normal recovery. The paired tests compare allocation identity, held bytes, reference bits, FIFO order and the exact retired buffers. The buffer ceiling and one-eighth slack rule stay unchanged.

Use the same timed streaming path with a moving camera and a stationary control. Inspect cache hits, evictions, queue waits and returned bytes separately from capture-free measurements. A reduction in bookkeeping need not change frame time. Repeat combined runs with the recording experiments, then remove each factor in turn to isolate any regression.

### Moving a verified store payload into RAM

This trial only affects an existing plain zlib disk cache with `LARP_DSTORAGE_STORE_ZLIB=1`. Keep that setting the same in each pair. It remains off by default. Use a separate no-store control. Keep the RAM limit, store budget, file contents, worker count and codec fixed. This path requires an admitted file-backed miss, no pressure at selection, no joint replay and no continuation. Memory sources and BCPack retain their existing reads.

- `LARP_INFLATE_REUSE=records` reads a header and a separate payload for verified results of at least 256 KiB. Compare with the unset control.
- `records_large` raises that threshold to 1 MiB to trade fewer file calls against fewer saved copies.
- `combined_records` adds the 256 KiB option to `combined`. Compare to `combined` directly.

Keep one location pinned until both reads and verification finish. A split I/O error discards the partial buffers and retries the original contiguous read once. A bad header, key, path, length or CRC takes the original eviction path. The destination write must succeed before RAM handoff. Retain the verified prefix only and charge the actual vector capacity, using the normal full destination size for reservation. Reused storage can keep an initialized prefix for the next exact read. Every ordinary decoder still receives an empty vector. The existing shard lock rechecks pressure and duplicate admission. Neither persistent record layout nor shader identity changes.

Use `LARP_DSTORAGE_CACHE_CHECK=1` in separate diagnostic runs. Reject any disagreement with decoding, including warnings after the final sample. The `dstorage: cumulative split store reads` snapshot at exit reports attempts, initialized and reused bytes, retries, and successful handoffs to RAM admission. A handoff may still lose a duplicate race. The snapshot does not wait for outstanding reads. Time store lookup, extra file operations, copying, request and frame tails separately. Compare memory pressure, RAM hits and startup again with short outputs, cache rotation, limited memory and a warm restart. Do not infer a frame-time improvement from copies avoided.

## Texture upload group shape

The internal GPU detiling helper converts tiled compressed texture blocks to a linear copy footprint. The trial changes which coordinates neighbouring lanes visit. It leaves the shader body that calculates addresses, the bounds guard, source loads, destination stores, copy order, scratch limits, texture resolution and mip selection intact. Lighting, material, shadow and ray-tracing programs are unaffected.

Use a native Windows `compiler-trials` build without `continuation`, `LARP_NO_MODS=1` and joint comparisons unset. Keep normal GPU detiling enabled. Set `LARP_DETILE_GROUP` before device creation.

| Value | Work per group |
| --- | --- |
| Unset or 0 | Original row of 64 compressed blocks |
| `tile` | 16 × 4 when block height is a multiple of four |
| `format` | Also use 8 × 8 for 16-byte blocks when block height is a multiple of eight |
| `words` | Original row shape with changed root constants only |
| `combined` | Format-dependent shape and changed root constants |

Other heights use a single row through the [linear lane index](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sv-groupindex). This keeps group count at or below the original. Smaller tiles can improve read locality while scattering writes for short elements. A narrower shape is only selected for 16-byte blocks in the format comparison. Smaller group counts and locality estimates do not establish better GPU times.

The process selects one internal compute pass and retains the shape alongside its pipeline. A missing template or a failed trial compilation or pipeline creation leaves the original row pass available. The original CPU fallback remains available if the row pass is unavailable. A readiness log confirms which trial compiled. Verify that eligible uploads occurred before interpreting timings.

The two command options also require `LARP_RT=hardware`. Each wave binds the compute pass and sets all 24 root words on its first dispatch. Until another binding, [D3D12 allows a partial constant update](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-constants-directly-in-the-root-signature). Compare every bit of the parameter array. Skip a write only for exact equality, otherwise send the inclusive range from the first changed word to the last. [Changing a root signature invalidates its bindings](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-a-root-signature). Discard all history at each bind and at the end of the wave, including when waves share a command list. The only operations between dispatches are resource transitions and texture copies.

The parameters stay borrowed from the live upload array. Each dispatch still sets both buffer addresses, even when every constant matches. Never suppress a dispatch, barrier or copy based on the words. A diagnostic build applies the proposed update to a copy of the previous words and checks all 24 results against the prepared constants. A failure forces a full write and invalidates the run.

On the same streaming route compare the ordinary row pass with `words`, and compare `format` with `combined`. Also check a route with frequent format changes. Measure command recording time, GPU time, frame-time tails and memory pressure separately. Fewer writes can still cost more CPU time when values rarely repeat. A shader fallback to rows can still exercise constant updates. Verify both kinds of work independently and preserve unchanged images and motion before considering a default change.

Run `cargo test --locked -p larp-gpu --lib --features compiler-trials detile_gpu` for coverage and mapping checks. Run the ignored `gpu_matches_cpu_detile_byte_for_byte` test alone with the D3D12 debug layer on each target adapter. It explicitly builds all three variants and checks CPU reference bytes, including an odd block height and partial row widths. Check both upload batching modes, memory pressure, the CPU path, a moving-camera streaming route and a stationary negative control.

The internal FXC compute helper is independent of prepared game programs. The runtime switch carries no game translation or pipeline description changes. A rebuilt executable may still change the startup manifest. Verify preparation and the warm restart separately.

### Software direct readback

On a separate Windows machine with [Microsoft WARP](https://learn.microsoft.com/en-us/windows/win32/direct3darticles/directx-warp), run this ignored test by itself in a fresh process. No title, caches or display are needed.

```powershell
cargo test --locked -p larp-gpu --lib --features compiler-trials detile_gpu::tests::warp_matches_cpu_detile_byte_for_byte -- --ignored --exact --test-threads=1 --nocapture
```

Require one test passed and `detile parity warp=true cases=198 writes=396`. A missing WARP device, failed shader compile, failed fence or one differing byte fails the test. Zero matching tests is inconclusive. It checks all three passes on eleven layouts through both the ordinary and grouped upload paths. The first scratch write has its own readback and the final texture must match the second write. Row padding is excluded. For each case, replay the same input with ordinary writes, an exact repeat and a single changed word at slot two. In the third replay, expand the second scratch buffer with [256 additional bytes per row](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_subresource_footprint). Verify its placement and compare the resulting texture to the CPU result. Verify the range emitted for both writes. The ordinary and continuation builds retain their original 66 cases and 132 writes.

Run the separate hardware test with the debug layer enabled on each supported GPU. The software check provides no information about physical adapter frame times, memory pressure or visual parity in motion.

### Geometry input readback

The explicit WARP check exercises the same internal compute shaders as the GPU geometry test. It runs without the title or a DXR adapter. It checks the original 33 dispatches across index decoding, positions and triangle copies. Each independent trial build also checks 60 triangle dispatches across three programs and 102 packed index dispatches across three programs. Cases include an odd triangle count, padded input, component order, invalid positions, and vertex counts on both sides of 64 and 128. Bytes after each output must retain the original fill pattern.

```powershell
cargo test --locked -p larp-gpu --lib --features compiler-trials rt::meshlet_bounds_tests::warp_checks_geometry_inputs -- --ignored --exact --test-threads=1 --nocapture
```

Require one passed test and `WARP geometry inputs verified with 563 guarded dispatches including packed reads, paired and block triangle copies and quantised position reads`. A fresh fence and owned resource references cover each submission. Reject a [removed device](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12fence-getcompletedvalue), failed signal or timeout before accessing results. Only the test binary contains the checks. They do not exercise hardware acceleration structure builds, traversal, cache reuse, visuals or frame rate.

### Packed index reads

Try `LARP_RT_PACKED_READS=blocks` with the same unmodified, native hardware RT trial build. Compare with the switch unset, then try `words`. The pass decodes packed geometry for the same acceleration structure builds. Each invocation still writes six 16-bit indices and pads an odd last triangle with zeros. The experiment changes no group size, buffer reservation, root argument, barrier or draw.

The first variant uses [Load2](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-byteaddressbuffer-load2) for two complete consecutive triangle words. For a single word it retains a scalar load. A pair sharing a block needs one record. The second variant also retains already fetched 32-bit words in the lane, using the absolute halfword offset to choose each value. Invalid block IDs, truncated data and indices equal to or above the vertex count leave only the affected triangle inactive. An invalid vertex on one side can share a word with a valid vertex on the other side. Reuse raw bits before checking each triangle, never the zeroed result.

Compare the time for packed geometry, total acceleration structure work, frame times and their slow tails. Watch for register pressure, divergent branches and cold pass compilation cost. In a model with 32,768 synthetic inputs the original, `blocks` and `words` requested 23,458,700, 20,808,426 and 16,449,367 input dwords respectively. These counts include rejected records and repeat every logical load. The model compared output and guard words with a separate reference and disallowed new read addresses. It excludes compiler optimizations, hardware caches and actual transactions.

Check the log for successful installation. A compilation or pipeline failure falls back to the original program. Run the geometry check above, verify asymmetric invalid neighbours and both corner orders, then repeat with direct and grouped decoding during separate device runs. Inspect silhouettes, reflections, shadows and motion against the same control. The decoder is private to this pass. Translated shaders, the pipeline file format and warm keys are unchanged. Include a separate warm restart.

### Paired triangle copies

This experiment changes one private compute pass used to fill the position pool for ray queries. Enable `LARP_RT_TRIANGLE_COPIES=pairs` or `shared` only in the independent Windows hardware RT trial with modifications disabled. Unset the switch for the control. The installed shader uses the same root signature, header, geometry order and 36 bytes per triangle as the original. It runs before the same acceleration structure builds, with the same waits. No ray, vertex, geometry, shadow or draw is dropped.

For untransformed float3 positions with 16-bit indices, peel a leading triangle if the index address is two bytes off a dword boundary. At least 64 aligned pairs must remain. Fetch the six indices of each pair with one [Load3](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-byteaddressbuffer-load3). A final singleton uses the original index loads. Clamp each index before fetching raw position words. The shared variant also checks for matches with the first three indices before fetching the second triangle. Divergent branches and fewer active lanes can cost more than the reads saved. Keep both comparisons.

Use the original dispatch for short, transformed, differently formatted or unsupported layouts. If compilation or PSO creation fails, prepare the original shader and pass the original constants. Select the work count and pairing flag together before calculating partial root updates. Confirm words 12 and 13 when crossing between paired and ordinary jobs. A successful setup message establishes availability only. Use the [diagnostic counts](check-experiments.md#confirm-paired-copies-and-queue-submissions) to distinguish actual paired commands from eligible preparation. In an unscored GPU capture check the position copy dispatches, the set flag in word 13 and the corresponding groups in X. Compare the number of eligible meshes, GPU time, actual bandwidth and register pressure. Never convert a count of shader loads to a frame-rate estimate.

The WARP check compares the original pass and both variants to independent bytes on twenty meshes. It includes all even index offsets within 16 bytes, short and odd lists, different strides, shared corners, invalid indices, nonfinite payloads, signed zero, header gaps and guards beyond the last triangle. Repeat on NVIDIA and AMD, including an 8 GB card. Verify matching positions and ray-query results, then inspect shadows and reflections in stills and motion separately from timed runs.

The pass is compiled during device setup. There is no change to translation, replacement programs, the position layout, driver blob keys or the offline job list. Changing the runtime switch in the same binary keeps manifest identity. Verify Full preparation and a separate warm restart on the actual package because a rebuild can affect startup identity.

### Quantised position reads

Set `LARP_RT_POSITION_READS=adjacent` or `striped` in a separate compiler trial. Use native Windows with hardware ray tracing and mods off. Leave joint and decoder packing overrides unset. A refused choice, a source layout change or failed pipeline creation keeps the original decoder. This applies only to quantised position inputs. No menu or visual setting changes.

Each group still produces up to 64 records. The trial assigns two records to each of 32 threads. They share the same header, scale and component order. Adjacent lanes handle consecutive pairs and can fetch two eight-byte records together with [Load4](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-byteaddressbuffer-load4). An odd tail or any other stride uses the original record width. Striped lanes handle the two halves of a group separately to keep neighbouring accesses close. Their last group may have fewer pairs. Both programs reuse the original reconstruction and invalid-coordinate logic. The constants, root signature, group count, reuse key, output allocation and direct and indirect command formats stay fixed. No translated shader, warm entry or release cache changes. No new runtime is required.

The geometry test adds 80 synthetic inputs sent to each of the three programs, including odd counts, short groups, nonzero bias, padding, exceptional values, signed zeros and rounding-sensitive transforms. Compare both trials byte for byte with the original on the same device. Also check the first 40 fixtures against a scalar reconstruction. Any disagreement disqualifies the trial. Check real adapter output separately, including unmodified reference images and motion.

Compare with the switch unset and with both variants. Keep the decode reuse and indirect settings fixed during the comparison. Repeat without them to find interactions. Record the vertex count, actual nonempty dispatch route and avoided duplicate work from a separate diagnostics run. Fewer repeated header loads in source can still cost more when a device broadcasts reads, uses wider waves or needs additional registers. Examine the timing of the entire build and its consumer before attributing any frame change.

### Aligned vertex copies

Compare `LARP_RT_TRIANGLE_COPIES=quads` and `tiles` with the original and the two pair choices above. These are separate runtime choices on the same independent hardware RT trial build. Both new modes keep the original code for transformed positions, formats other than float3, counts below 128 triangles, unsupported layouts and any failed setup. For untransformed float3, test independent index buffers with aligned 16-bit and 32-bit entries and nonindexed streams. Both modes preserve the geometry header and all output offsets.

- `quads` peels up to three leading vertices so the main stores start on a 16-byte boundary. Each lane reads four indices and writes four positions as three [Store4 operations](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-rwbyteaddressbuffer-store4). If a group of 16-bit indices begins in the high half of a word it reads the three aligned words containing the indices. The last few vertices use individual stores.
- `tiles` uses the same reads but stages each group in 3 KiB of shared memory. Consecutive lanes write neighboring 16-byte blocks. Every lane of a group, including the unused lanes in a short tile, must reach the same [group barriers](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/groupmemorybarrierwithgroupsync). Measure the cost of these waits and shared storage alongside shader duration and memory transactions.
- With no indices and a 12-byte stride both modes copy the original dwords directly, finishing a partial vector with individual words. The input and output addresses remain dword aligned. All paths keep the active group count in word 12 as a thread count. Word 13 is zero for generic, one for paired, two for aligned blocks or three for the linear stream.

The WARP suite adds 40 synthetic comparisons against the original and both new shaders plus eight forced one-group repeats to test reuse across tiles. Require every output byte and the surrounding guards. Inspect separate captures, then compare uninstrumented GPU and frame time with the same camera, RT, shadows and native resolution. Shader setup, driver fallback and cache checks are the same as for the paired paths.

## Repeated pipeline bookkeeping

The driver still receives the same pipeline changes, root bindings and draw commands in the same order. This experiment targets CPU work **after** a pipeline switch. It can avoid looking up a previously recorded base pipeline twice to record its diagnostic name and retain its COM reference.

Use a Windows build with `compiler-trials`, without `continuation`, `LARP_NO_MODS=1` and no joint trial. Select `LARP_PSO_HOLD_REUSE` before launch.

| Selection | Behaviour on one command list |
| --- | --- |
| Unset or 0 | Never |
| `eager` | After both ordinary bookkeeping operations on the first eligible switch |
| `repeat` | After both operations and a repeated name lookup on the same list |
| `paired` | Repeat plus avoiding the second set lookup for a known paired name |
| `roots` | Repeat plus four recent root signature holds |
| `combined` | Repeat with both changes |
| `fused` | Keep the repeat and root hints. Store the name bit and buffered hold bit together in one exact table. |

In the paired and combined modes a previous name insertion normally also records the hold. A raw variant can instead pin its object on the list directly. First notes of non-base objects and missing interfaces set a bit in a 64-bit exception mask. The mask can only force an ordinary lookup, including on collisions. Every alternate draw path that records a new name must either pair it with a hold or flag the exception. Root signatures use their own four full addresses. They never establish pipeline membership.

Each of the 16 buckets holds two complete addresses. Low address bits alone give poor distribution for aligned objects. A collision can only miss the shortcut. A list change or full reset clears the hints alongside the two sets. A same-list flush moves the COM references to the host list and preserves membership. Variants, missing COM interfaces and the first-bind guard keep their original handling. The added storage is 36 pointer slots, a 64-bit mask and control state per recording in the trial build. Only the fused mode allocates a joint table. Its diagnostic configuration also maintains the two original sets. The setting does not change prepared programs, cache layout or keys.

The fused table keeps every byte of the address in native order and hashes the original integer. The entry payload occupies nine bytes on x64, before capacity rounding and table metadata. Either bit can arrive first. A raw variant with a direct list reference adds only a name. If a cached reference is missing, ask the list to retain the live interface directly. A later buffered hold is independent. A root can create a hold without creating a pipeline name. Retire large tables under the same capacity rule as other recording scratch. In a diagnostic run use both original sets as the reference and compare the decision for each lookup.

In seven synthetic streams with 1,024 lists each, the combined path performed 4,605,345 name and hold lookups. The fused proposal performed 3,147,788. This excludes the unchanged recent hints. Table growth can increase peak memory in some mixed workloads. Measure actual allocation sizes, clearing cost and frame times separately.

Run the [Windows checks](check-experiments.md). The isolated WARP test uses real buffer interfaces as stand-ins for two pipeline objects and a root. It checks recording, a direct list hold followed by a buffered hold, two flushes, close, reset and release on direct and compute lists. Require the exact success marker in both trial builds. This fixture issues no draws and cannot establish driver timings or visual parity.

Run `cargo test --locked -p larp-gpu --lib --features compiler-trials draw::pipeline_holds`. Repeat ordinary recording and reset coverage with the control and continuation builds. Compare CPU recording time on short lists, all-new pipelines and alternating materials. In a separate trace check identical bind counts, names, order and first-bind waits. The hint can miss on long cycles and costs a probe when active. Never attribute a reduction in bookkeeping to faster driver calls. Compare both admission policies. If the combined trial regresses, test paired and roots separately under the same conditions. Check the cost of the extra comparisons and storage on lists with little reuse before changing the trial.

## First use of unrelated pipelines

The first `SetPipelineState` on a host object needs protection against simultaneous use by different workers. The normal 64 locks also make unrelated objects wait when their addresses select the same lock. This trial subdivides each of the 64 original buckets into 64 smaller buckets. A second address calculation retains bit 3 and uses a different multiplier. The `wide` mode uses 4,096 mutexes per process. It needs no per-object allocation. Two addresses that previously landed in different buckets still use different locks.

Use `LARP_PSO_BIND_HANDOFF=wide` only with the native Windows `compiler-trials` build, hardware RT and mods disabled. Disable other joint trial modes. Leave the first-bind lock enabled. Compare with `1` for the same publication policy on 64 locks and `0` for the original queue policy. Keep the override present between arms and use a fresh process each time. These choices have the same warm manifest identity. An ordinary launch without the override is a separate reference. Keep startup preparation fixed across the comparison.

Every call still reaches the driver. All call sites, variants and startup workers use the same table selection for the process. A waiter may release its lock early only after an acquire load sees the release from its own object's completed first bind. A collision and a failed first call leave the other object's first-use requirement intact. Later calls still use the existing single-load shortcut.

### Select slow first calls by type

An unprimed trace can show long driver calls on compute and graphics pipelines. A long wait on a shared lock has a different cause. To target both kinds, use two to sixteen private logs from separate, completed control processes with the same adapter, driver, build, cache preparation, route and lock mode. Leave prebinding unset and use `LARP_PSO_BIND_TRACE_US=500`. Keep those logs and the resulting keys private.

```text
node scripts/pipeline-stalls.mjs --first --json --limit 128 control1.log control2.log
node scripts/pipeline-stalls.mjs --first --limit 128 control1.log control2.log
```

Only an unprimed base object's first driver call of at least 500 µs with a `ready` or `busy_first` guard qualifies. Count the largest such API time per type and blob once per session. Require at least two sessions and at least half the input sessions. Rank by session count, lower median cost, then key. Every input must have eligible events. Check the reported selection before using it. Repeated eligible lines from copied logs, missing or mixed trace formats, dropped records, priming and incomplete launcher sessions can invalidate the comparison. The tool cannot verify the driver or route. The original graphics selector is still available without `--first`.

Set `LARP_PSO_PREBIND` to the second command's single output line in a new trial process. A `first:` list admits up to 512 comma-separated entries, each a lowercase `c` for compute or `g` for graphics followed by 32 lowercase hex digits. It requires native Windows, `compiler-trials` without `continuation`, `LARP_RT=hardware`, `LARP_NO_MODS=1`, the first-bind lock and no joint override. Keep all other choices fixed. Compare against `LARP_PSO_PREBIND=0` on a fresh process. Keep the exact list fixed for all candidate walks.

Only existing retained startup objects that have not been requested can use a slot. There is no new compilation request or GPU submission. The worker checks again after acquiring its first-bind lock. A cancellation before the driver call restores the guard and frees the typed slot for a later matching worker. A setup or close failure disables further admissions. Compare counts in `PSO prebind: first-use selection` and `PSO prebind: first-use totals`. Require successful calls of the intended kinds, zero failures, and paired traces showing whether the original stalls remain. A hit on a duplicate description may leave the object used in play cold. Do not interpret the sum of the selected costs as saved frame time.

With tracing off, compare time to play, warm frame times, 1% lows and p99 stalls. Check matched visuals, motion and a separate warm restart on both hardware families. A one-time improvement near startup may leave sustained performance unchanged. This reuses the existing driver, private command list and runtime switch. It changes no prepared shader, graphics manifest, pipeline key or player dependency.

### Warming a compute pipeline on the observed command list

A compute pipeline may first be used on a direct list or a compute list. The ordinary prebind path always records on a direct list. This independent experiment tests whether matching the original list type changes a recurring first-use stall. It cannot make the driver retain a warmed state.

Record two to sixteen unprimed control sessions as above. The current bind trace also records the actual host list type in `command_list`. Keep both the input logs and output pipeline keys private.

```text
node scripts/pipeline-stalls.mjs --lists --json --limit 128 control1.log control2.log
```

- Use the returned `control` and `value` separately as `LARP_PSO_PREBIND` in fresh processes. The plain command without `--json` prints only the candidate value. Keep a separate unprimed control.
- The selector keeps the same eligibility, ranking and 512-target ceiling as `--first`. It ignores variants and omits a compute key if any sampled base bind, including a fast repeat, records the other list type. It requires at least one recurring compute-list target within the requested limit. Do not merge old and new logs.
- The control uses `first:` and all direct lists. The `lists:` candidate selects the same keys in the same order. Only `a` entries use a compute list. Both `c` (compute PSO) and `g` (graphics PSO) use direct lists. Selection is disabled when compute lists are unavailable. Keep the original queue settings unchanged.
- Check `compute_lists` in the first-use totals. It counts successful, closed prebinds on compute lists. Check cancellations, startup time, repeated slow calls and overlaps with late frames. A zero count, a failure or unequal work cannot establish the intended comparison. Turn tracing off for scored runs.

Startup uses separate idle lists and [matching command allocators](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-reset). A closed pair can be reused by another startup worker of the same type on the same device. Each type can hold up to its peak concurrent recording count until startup ends. No list runs on a queue. Test both list types on WARP, then compare hardware controls, motion and a separate warm restart as above. The trial adds no compiler requirement, shader output, pipeline identity or cache format.

### Collision checks

The first attempt took twelve high bits from the existing address mix. That left 13,219 unrelated first uses behind a busy lock in a synthetic case with closely spaced addresses. With the second address calculation that count was zero for the same inputs. In a different mixed case the original 64 locks gave 23,020 such waits, twelve high bits gave 120 and the revised table gave 48. This model used 12,288 simultaneous bursts and 225,112 requested binds for the mixed case. Only 1,763 of those bursts finished earlier in the model. An intentionally repetitive stride case still gave 12,011 collisions on the revised table. The model assumes fixed service times, ignores operating system scheduling and does not measure driver or frame time.

Run the [focused checks](check-experiments.md) and compare cold and warm runs with [the slow bind procedure](continuation-map.md). Keep trace collection separate from scoring. Check device removal, crashes, nonmatching draws and unexpected memory growth on each adapter. A reduction in unrelated waits cannot improve a scene dominated by repeated calls to already bound objects. No shader, cache file, drawing order or quality setting changes in this experiment.

### Split persistent address collisions

Use `LARP_PSO_BIND_HANDOFF=spread` with the same prerequisites and the first-use lock enabled. The first 4,096 lock positions remain the `wide` control. The next four bits from the second address calculation choose one of sixteen pages. Positions for the same old lane are 4,096 mutexes apart. Taking the new position modulo 4,096 always recovers the original lane. There is no new lookup table of active objects, wait protocol or unlock operation. A loader or worker resolving the same address gets the same lock throughout the process.

A separate model with a short-lived registry of active addresses eliminated unrelated waits on the initial cases. It required registration, cleanup, capacity handling and a second acquisition. The fixed split keeps the existing publication flag and guard. A different single address calculation without the original lane constraint could introduce new collisions. Keep these costs and alternatives in mind when comparing a larger table with the existing guard.

A fresh model used 32,768 bursts per case. Each burst used 2 to 48 simultaneous workers. An unrelated wait here means the first request for one address found the lock in use by another address. A faster burst means the last simulated call finished earlier than with `wide`. The model gives both arms identical service costs. It omits lock overhead, cache-line traffic, scheduling and driver behavior.

| Synthetic case | Requests | Unrelated waits with wide | With spread | Faster bursts |
| --- | ---: | ---: | ---: | ---: |
| Mixed spacing | 604,308 | 117 | 6 | 16 |
| Repetitive stride | 609,888 | 34,224 | 0 | 2,275 |
| Scattered addresses | 593,892 | 1,307 | 88 | 112 |
| Random stride | 609,888 | 1,168 | 36 | 112 |
| Fixed page strides | 609,888 | 0 | 0 | 0 |

Even eliminating most unrelated waits can leave nearly every burst unchanged. The experimental build reserves a total of 65,536 mutexes for both expanded modes, in addition to the 64 control locks. The increase over the previous trial build is 61,440 times the target's mutex size. Check CPU working set and cache pressure. The regular continuation build excludes the table. No GPU storage, shader bytecode, pipeline descriptions or persisted cache identifiers change. Use the same setting presence throughout the compared runs.

### Separate lock acquisition from driver work

Use the unscored trace described in [slow pipeline switches](continuation-map.md). Compare `LARP_PSO_BIND_HANDOFF=1`, `wide` and `spread` in separate processes with `LARP_PSO_BIND_TRACE_US=500`. Keep prebinding and every other choice fixed. Run `node scripts/pipeline-stalls.mjs --timing session.log` on each completed private log. Disable tracing on both sides before scoring.

For a slow call the outer interval contains lock acquisition, driver time and other work. The new `guard` section separates these intervals without adding them twice. It counts only reported calls, so it cannot show all locks or all contention. Each worker can overlap other workers.

| Field | Interpretation |
| --- | --- |
| `stripes` | 64, 4,096 or 65,536 when a recorded call used the guard. Zero means this group has no observed lock attempt. |
| `none` | No lock attempt. A completed first use and a disabled guard can both produce this result. Keep the guard enabled. |
| `ready` | The lock was available to the first probe. |
| `busy_done` | The first probe found the lock busy. The exact object's first bind was complete when this worker obtained it. |
| `busy_first` | The first probe found the lock busy. This object still required a first bind when the worker obtained it. Check for unrelated contention or an earlier unsuccessful attempt. |
| `acquisitionUs` | Total elapsed microseconds from the probe through acquisition, including scheduling. `busyFirstUs` and `busyDoneUs` are subsets. |
| `otherUs` | Total elapsed time excluding both acquisition and the driver call, including rounding. |

Use the earlier `apiUs` field for driver cost. The offline warm-up selector continues to exclude concurrent first binds and uses only the measured API cost when present. A long wait with a short call supplies no reason to warm that pipeline. A legacy timing log has no guard breakdown. The reader checks for mixed formats and observed lock counts before filtering. Training also compares them across sessions. Records without a lock attempt cannot establish the lock count, so check the process setting independently. The trace probe itself changes the length of the critical section. Check release and debug-layer behavior independently.

## Ray-tracing preparation inputs

This trial compares the last **issued** compute inputs with the next dispatch in one pass. It never advances the saved values on a decode hit. The index decoder, position decoder, instance pass and triangle copies each start from fresh bindings. A zero source is always written. Compare all 64 source bits. Keep every output address, table switch, barrier, dispatch, geometry and shader unchanged.

Use a native Windows `compiler-trials` build without `continuation`, `LARP_RT=hardware` and `LARP_NO_MODS=1`. Leave joint comparisons, separate packing and counts unset. Set `LARP_RT_INPUT_WRITES` once per process.

| Value | Input writes |
| --- | --- |
| Unset or 0 | Existing bindings |
| `changed` | Skip identical sources and identical complete constant blocks in the two decoders and instance pass |
| `span` | Also write only the first through last changed word, including the existing triangle constant comparison |
| `word` | Additionally use the single-value setter for a one-word decoder or instance change |

Direct3D 12 permits [partial root constants](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-constants-directly-in-the-root-signature). [Changing the root signature](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-a-root-signature) requires fresh arguments. Each state lives only in an uninterrupted interval after selecting its own signature. The first input reduction in each decoder or instance pass is reported once. No change to prepared shaders, persistent cache files or pipeline keys is needed.

Run `cargo test --locked -p larp-gpu --lib --features compiler-trials rt::input_writes::tests` and the existing `position_constants_first_bind_repeats_and_all_change_masks` test. Compare with geometry reuse unset, then repeat with `LARP_RT_DECODE_REUSE=compact`. Check byte identity and CPU recording time separately. An extra scan can be slower when most inputs change. Include a stream of unrelated geometry and inspect command counts in a separate diagnostic run.

For the isolated WARP check, use `cargo test --locked -p larp-gpu --lib --features compiler-trials rt::input_writes::tests::warp_replays_compact_positions_with_partial_inputs -- --ignored --exact --nocapture --test-threads=1`. Require one passed test and `WARP compact positions verified for four input paths and four reuse policies`. It predicts the output and binds the position shader on a fresh list for each of the sixteen combinations. Eleven requests must resolve to eight dispatches with the correct addresses, position bytes and untouched padding. The fixture exercises compact recording directly, independent of the runtime allocation threshold. It cannot measure hardware RT performance.

## Group ray-tracing decoder calls

Measure the CPU cost of issuing the two private decoder passes. [Direct3D 12 indirect execution](https://learn.microsoft.com/en-us/windows/win32/direct3d12/indirect-drawing) can carry the input and output addresses, all constants and a dispatch in one record. The group still executes every required shader dispatch. Each geometry keeps the address chosen by the existing decoder, including hits and compact allocations. Game shaders, ray counts, resolution, shadows and acceleration structure builds stay unchanged.

Use the independent, unmodified native hardware RT build described above. Set `LARP_RT_DECODE_DISPATCH` once before startup.

| Value | When to group |
| --- | --- |
| Unset or 0 | Original per-dispatch recording |
| `indices` | Packed indices only, at least eight actual calls |
| `positions` | Quantised positions only, at least eight actual calls |
| `both` | Both decoders, each checked independently |
| `dense` | Both decoders, at least 32 calls per phase |
| `tail` | Issue a direct prefix when only the last eight or more calls fit |
| `slack` | Use only space left behind when the list moved on to another chunk |
| `reuse` | Prefer that space if an entire selected suffix fits there, otherwise try the active chunk |
| `guarded` | Same choice with only the first eighth of the active chunk eligible |
| `grow` | Same threshold as both, but allow the ordinary list scratch allocator to acquire another chunk |

Only phases with up to 1,024 original requests can collect work. Check available list space before reserving a CPU vector, except in the growth comparison. If even the minimum group cannot fit, issue work directly. The number of requests can exceed actual calls because the decoder reuses results. Check the actual calls and the live upload cursor before recording. Reserve 48 argument bytes per grouped call. In the normal trial the entire batch must fit in the current list scratch chunk. A failed fit never advances that chunk. Filling it can still make a later allocation grow, so check total memory per list. Track both system memory and local memory. The growth comparison can cost a new 4 MiB chunk and should be measured separately.

The two command signatures use the actual decoder roots. Each record carries the full 64-bit raw SRV, the full UAV, four or five constants and a three-word dispatch. The four-word case ends with one padding word. Indirect execution ends the phase because the API clears the modified roots. Input reuse on later passes begins from fresh state. The argument slice is CPU-written and held until the recording is released. A missing signature, allocation refusal, unsupported list, inconsistent group count or overlapping output keeps the whole phase direct. The direct fallback retains incremental root updates when selected. There is no partial indirect retry after submission.

The first version could reserve temporary CPU storage even with no upload space. Compare `both` with `tail` to isolate the effect of using the last gap in a chunk. In the latter mode the allocator must grant the final group before the first direct call. A refusal leaves the entire phase direct. No direct calls follow the indirect group. Check for higher upload traffic and earlier growth in the next phase alongside any CPU change.

### Preserve upload space for later allocations

The three additional policies use the same direct prefix and final group as `tail`. When an ordinary request moves on, record the larger of the previous free range and the newly skipped range. Keep only the chunk index, capacity and cursor. Reset them before returning any chunk to the pool. Recheck the index, mapping, capacity and aligned range in the same session as reservation. Never merge ranges across buffers. A list can have no active chunk immediately after moving on.

In `slack`, neither the active cursor nor the sequence of ordinary allocations changes. Short lists may get no groups. In `guarded`, the active limit is an absolute offset of 32 KiB for a 256 KiB chunk or 512 KiB for a 4 MiB chunk. Ordinary work can already have consumed that allowance. This restriction reduces the risk of early growth but cannot eliminate it. Use `reuse` to test the same placement without that limit. All three remain development comparisons. The extra index and cursors exist only in the independent trial build.

In an allocation model, writing arguments from the opposite end reduced padding but did little for chunk demand. A separate synthetic set with 6,144 lists and 196,996 decoder phases gave these counts. The comparison uses the same ordinary requests with grouping off. The middle column counts lists that held more chunks than that control. It does not count new driver allocations or measure simultaneous VRAM use.

| Placement | Lists with extra chunks | Commands in groups |
| --- | ---: | ---: |
| `tail` | 247 | 11,536,686 |
| Opposite end, model only | 247 | 11,538,762 |
| `reuse` | 226 | 11,540,126 |
| `guarded` | 7 | 5,842,771 |
| `slack` | 0 | 2,163,945 |

Check actual command coverage, memory pressure and CPU and GPU times together. Compare against both direct recording and `tail`. Check a short list, consecutive rotations, late reservation failure, reset and reuse of the same list, and upload and GPU upload heaps. Verify every ordinary destination and transform on control and `slack`. No throughput or frame-rate conclusion follows from the model.

### Verify dispatch and fallback

Run the combined checks and require `WARP decoder dispatch verified for 992 direct and 352 indirect outputs`. For a focused repeat use the following command.

```powershell
cargo test --locked --jobs 2 -p larp-gpu --lib --features compiler-trials -- --exact --ignored --no-capture --test-threads=1 rt::decode_dispatch::tests::warp_compares_indirect_geometry_on_direct_and_compute_queues
```

The software test compares each half of a readback with a CPU reference on direct and compute queues. It exercises the production range selector against a private mapped upload buffer. Repeat each path with ordinary and pooled CPU storage. The latter must reuse the seeded allocation with an empty length and return it empty, including after refusal. It checks twelve grouped commands, four direct commands followed by eight grouped commands, and complete replay after another reservation consumes the active or skipped range. It checks the argument pointer and offset before writing, and confirms that the allowed range is exhausted. Direct replay uses the incremental span writer. Inspect all padding and guard bytes. A separate test checks the compact cursor, including the minimum group sizes. The isolated WARP test uses a private upload buffer. Production scratch lifetime, cold costs, real queue pressure and acceleration structures require physical tests.

Confirm successful signatures and actual grouped use for both constant counts in an unscored run. Compare short and long geometry batches, frequent reuse, sparse misses, many distinct meshes and a full scratch chunk. Check direct fallback, duplicate outputs, GPU validation messages, time inside preparation, decoder GPU time and per-list memory. Verify matched geometry, shadows and reflections before attributing any change to performance. A lower count of CPU API calls alone cannot predict frame rate. No translation, shader cache, prepared description or startup database format changes are required.

## Defer ray-tracing descriptor copies

The optional prebuild memo stores a device-specific triple of result, scratch and update-scratch sizes. A bottom-level job used to copy and patch the geometry array before it could find an existing entry. With `LARP_RT_PREBUILD_MEMO=defer`, a lookup can use the original descriptions plus a bit mask of buffers and transforms that will be bound later. Each mask belongs to exactly one geometry. The same mask supplies the transform-presence bit for update compatibility. The job and its GPU addresses remain untouched.

The path requires native Windows, hardware RT and no mods in an independent `compiler-trials` build. Leave joint and decode packing/count overrides unset. Only jobs with 1 to 32 triangle descriptions, pending addresses, a matching count and a nonzero stand-in qualify. Other requests use the ordinary sizing path. The shared per-device cache compares the complete key. On a miss, sampled check, invalid device or disabled cache the driver receives the original fully adjusted array. Never hold the cache lock while calling the driver. A discrepancy disables that device's memo and the driver result wins. The existing `1` mode and unset default remain available.

In a synthetic comparison of 73,728 sizing requests with a mix of reused and new layouts, the ordinary path copied 32,838,288 descriptor bytes. Deferring the copies would reduce that to 15,191,064 and reduce the number of temporary geometry arrays exceeding four entries from 27,954 to 9,661. The counts include unsupported jobs and direct queries. They describe cumulative CPU work in a model. They do not measure peak memory, GPU time or game performance.

Compare no memo, `1` and `defer` on the same binary. Run the [focused checks](check-experiments.md) first. Test preparation, cold misses, warm repeats, refits, transforms, position and index decoding, and heavy layout churn. Check for unexpected cache disablement or driver validation errors. In a separate diagnostics run compare `requests` and `materialized` with the job BLAS hit, bypass and validation counts. `avoided_bytes` measures only the temporary description copy. It excludes key allocation and the cost of computing presence. Inspect end-to-end CPU time as well as the isolated timers. Verify matching geometry, shadows and reflections on physical hardware.

This mode shares the runtime-only prebuild option. It requires no shader translation, prepared cache migration or change to graphics settings.

### Reuse space for large keys

The old ten-word temporary key fits up to two triangle descriptions. `LARP_RT_PREBUILD_MEMO=pooled` keeps the ordinary sizing and reuses storage for larger keys. `combined` also defers description copies. Compare all three development modes against `1` and the unset control. The opt-in conditions above apply to all three.

For array-layout bottom levels with 3 to 32 entries, the calling thread takes a private temporary key and clears it before return. It can retain an empty buffer for 130 to 256 words, with at most 2 KiB of spare key data per participating thread. A nested query gets independent storage. The cache still owns its full immutable keys. Small keys, top levels and unsupported layouts bypass this pool. Loss of the thread slot only costs another temporary allocation. There is no shared free list or GPU resource in the pool.

An isolated model simulated 267,880 requests across six worker counts with a 4,096-entry clock, nested lookups, invalid shapes, device check failures, interrupted queries and unavailable thread storage. Of 199,342 large lookups, 192,701 reused space and 6,641 needed a fresh buffer. Separate mutations that left old words, overlapped nested keys or retained a borrowed cache key all failed. This tests ownership in a model. The run does not establish the distribution of sizes, worker counts or nesting in the game.

On Windows use the exact tests to check partial encodings, concurrent queries, device isolation, capacity limits and a driver that calls the memo again. For each site inspect `loans` and `reused` in the separate `RT prebuild key storage` debug report. Their difference counts fresh large-key requests. It excludes storage for permanent entries. Profile complete sizing time because the key timer excludes taking and returning a buffer. Check process memory with many short-lived threads. Leave both the diagnostic switch and logging off for scoring.

## Single-record indirect arguments

The ordinary safety shader prepares up to 64 indirect argument records per group. Where the CPU knows there can be only one record, a single thread can charge the same work without exchanging values through shared memory or using the three group synchronization points. This does not remove a host ordering barrier, a draw or a dispatch. A GPU may still schedule a full wave and switching between the two pipelines may have a cost.

Use `LARP_CLAMP_SINGLE` on a native Windows `compiler-trials` build without continuation, mods or joint overrides. The unset control uses only the original pass. Try `observe` for eligibility counts without creating an extra pipeline. `split` targets dispatches that need separate group bases. `guarded` targets already guarded lighting dispatches. `all` covers both, without enabling a guard or split that was previously off. With `LARP_LOG_TRIAL_COUNTS=1` in a separate diagnostic process the [v2 report](check-experiments.md#read-a-private-trial-log) gives checked batches, eligible batches in the selected mode and actual scalar selections. Check `SPLIT_SCALAR` separately for the packed writer. Check for a compilation warning when the eligible count grows but there are no selections.

Both shaders use identical record limits, input and output layouts, count handling, padded word copies, split expansion and diagnostics. The new path requires a single pass with one advertised and one dispatched record. It accepts an already guarded dispatch with an optional count, or a supported split dispatch. A repeated record can expand to four executions after recording, so repeats always keep the group shader. Checks, rectangle expansion, other flags and unavailable pipelines keep the group shader too. The atomic charge saturates and retries with the observed budget. An exact fit succeeds and zero-cost work remains valid after exhaustion. The original pipeline still provides the driver identity probe.

A CPU simulation compared single-active-record arithmetic from both sources with an independent wide-integer reference for 532,480 synthetic cases, including 60,612 empty counts, 42,980 exact fits and 211,758 simulated retries. All outputs and budget words matched. Separate negative cases exercised changed padding, stale retry values, dropped mesh statistics and incorrect split and count handling. This does not compile HLSL or validate hardware scheduling.

### Verify the argument results

The [combined checks](check-experiments.md) require the software readback in both trial and diagnostic configurations. Require `WARP clamp verified 414 cases on two queues for three paths` in each. For a focused repeat use these commands.

```powershell
cargo test --locked --jobs 2 -p larp-gpu --lib --features compiler-trials -- --exact --ignored --no-capture --test-threads=1 indirect::single::readback::warp_matches_scalar_and_selected_clamps_to_groups_and_cpu
cargo test --locked --jobs 2 -p larp-gpu --lib --features compiler-trials,diagnostics -- --exact --ignored --no-capture --test-threads=1 indirect::single::readback::warp_matches_scalar_and_selected_clamps_to_groups_and_cpu
```

Each run checks private output slots and all ten budget words against a CPU reference on direct and compute queues. It exercises the original pass, the scalar pass explicitly and the actual pipeline selection function. Synthetic draws and mesh work cover arithmetic and fallback. Only the 174 eligible dispatch cases in each set should select the scalar pipeline in production mode. The test checks fallback selection with no extra pipeline and protects padding around each range. It only reads the results. No generated command executes.

On real NVIDIA and AMD hardware compare cold creation cost, warm time in clamps and the surrounding commands, pipeline transitions, total clamp counts, changed records, budget pressure, frame-time tails and output. Test both high and low concentrations of qualifying calls. Concurrent groups can still compete for a shared list budget. Review any changed indirect work or visual discrepancy before considering a speed result. The additional runtime-only pass is compiled by the existing system compiler. No prepared shader, startup database or translation format changes are required.

## Group split dispatches

A nonrepeating split can issue six separate `ExecuteIndirect` calls, six group-base updates and one restore. The optional command signature supplies one constant at the existing group-base slot followed by one dispatch. This retains the original compute program, dimensions, clamp limits, per-list budget, split count ceiling and ordering barrier.

Set `LARP_SPLIT_COMMANDS` only on independent native Windows hardware RT trials with mods off. Leave hoisting, raw reflections and competing command replays off. Keep the active split policy identical across comparisons. No new split, guard or adaptive policy is enabled by this experiment.

- `observe` counts candidates without creating an extra shader, table or signature.
- `short` handles two to four parts. A 16-byte record contains the starting group and the three dispatch arguments. One call reads the set, then the original constants are restored.
- `prefix` handles five or six parts. An immutable upload contains five full rows. A GPU-written count selects complete rows, with a single variable last row stored in the list. The first call reads the prefix and the second reads the last row. The complete constant block is restored after each call. Only one-dimensional, nonempty work can have a nonzero prefix. Empty suffixes need no shader invocations.
- `combined` chooses between the two layouts by the existing active part count. The ordinary 72-byte reservation is sufficient for either. No count or command data is read back to the CPU.

The cache owns up to 64 exact root signature and parameter combinations, including refusals. Unavailable storage, unsupported commands and unsuccessful setup retain the ordinary writer. After writing a packed range the layout stays paired with its consumer. The faster command requires a live, matching compute root, pipeline and complete constant image with a zero group base. Otherwise the existing dispatch-only signature executes the same work with ordinary base updates. The long form uses the remaining thirteen words for ordinary dispatch arguments and a few predicates. With five parts, the first four triples fit and a flag selects the fifth. With six, three triples fit. The last four words select a full row at index 3 and a final row at index 3, 4 or 5. Selecting a final row at 5 also selects a full row at 4. No index runs both a full and a final row.

The first layout kept all six ordinary records and appended six more records with explicit bases. A model of 2,048 mixed command lists needed larger buffers on 397 lists. Keeping just the new records still grew 88 of 2,048 lists in a second, all-six workload. The shared-prefix layout fits the existing reservation on every list. It adds one 80-byte immutable upload payload for the device, subject to allocator rounding. Pipeline and signature memory are separate costs.

A second model compared nonempty dispatches in order, budgets, base values and neighbouring root words for 481,280 requests. It exercised 96,287 simulated late fallbacks. The first packed layout predicted 2,114,834 command and root calls against 4,327,784 for the original sequence. A late fallback had to try two commands for most indices. Reusing the space for ordinary triples reduced the five-part fallback from 15 calls to 11 and the six-part fallback from 18 to 15. The original six-part sequence still costs just 13 calls. A confirmed, grouped prefix takes four. The recorder now uses the validated root words directly without a second search.

The same simulated inputs with this repair produced 1,980,947 calls. This excludes driver cost, setup and unrelated calls. A smaller call count cannot establish a frame-rate improvement. The two restores can write more data, and count-buffer reads can add GPU work.

### Verify the split data and consumer

The [Windows checks](check-experiments.md) select `indirect::packed::readback::warp_checks_split_writers_and_constant_dispatch_consumers` in both trial builds. Each must print `WARP split dispatch verified 600 writer and 80 consumer cases on both queues`. Check writer data first. Generated commands are read back without execution. The second stage uses small CPU-authored commands to test both real signatures, the nonzero constant offset, count predicates, fallbacks and all neighbouring words after restoration. The ordinary group and single-record clamps keep their existing output when packing is disabled.

In a separate diagnostics run enable trial counters. Use the [v2 split summary](check-experiments.md#interpret-split-calls) to compare eligibility and preparation with grouped and late issues by size. A recording that fails to bind can prepare data without issuing commands. `SPLIT_PREFIX` counts long packed reservations and `SPLIT_PARTS` sums the existing part ceilings. Compare the single-record switch both on and off. Check cold and warm costs, driver validation, waits, held buffers and matched images, including lighting, shadows and motion. Keep a control on the same hardware and compiler path. This runtime-only experiment does not change title translation, cache keys, startup database layout or stored graphics settings.

## Checking texture choices

A memory snapshot can look normal just after the game asked for a less detailed texture. For an isolated Play diagnostic, build with `compiler-trials` and without `continuation`. Use the existing evidence inventory and `LARP_EVIDENCE_TELEMETRY=1`, then set `LARP_LOG_NATIVE_DETAIL=1` in the same fresh process. Keep mods, upscaling, frame generation, manual texture reductions and budget overrides off. Apply the same check to both arms. Full preparation, ordinary Play and the continuation package do not emit this result.

The hook subtracts the final drop from the chosen band with saturation. The first actual reduction in this process stays recorded, even during warm-up, between periodic samples, or after the final periodic sample. A drop requested for band zero cannot reduce it. The flag does not change pressure, texture choices, residency, shader identity or cache format.

A valid Play record needs the usual complete stream plus `textureGuard` equal to `unchanged` on the final `end`, at least two `textureSamples` and positive `bandChoices` between the first and last samples. The first counter is sampled just after its timestamp and later counters just before theirs, always before writing the record. Reject a missing marker. A `detail-rejected` event preserves the reason and counts without completing the run. Check for a coarser choice, manual reduction, simulated budget, missing hook, reset counter or insufficient coverage. A simulated limit is useful for diagnosis only. Record the physical adapter and memory independently.

This measures the streaming request. It cannot verify the texture actually shown, the internal resolution, ray tracing, shadows or motion. Check the matched images and clips separately and keep performance runs capture-free. Repeat on real 8 GB and larger adapters before comparing memory behavior.

## Searching the ray tracing instance table

During top-level construction, the conversion shader maps each named bottom-level structure to its current GPU address and position offset. The normal shader uses a binary search. Each new address depends on the preceding read. On an unmodified Windows hardware RT trial, `LARP_RT_INSTANCE_SEARCH` can ask for the midpoint and both possible next probes together. Strict comparison preserves the first occurrence of a key when the submission path hides pending builds by repeating an earlier key.

| Value | First steps of each lookup |
| --- | --- |
| Unset | Original binary search |
| `two` | Pair the first four binary steps in two rounds |
| `three` | Pair the first six steps in three rounds |
| `wide` | Pair steps whenever both children are in bounds, up to sixteen rounds |
| `pivot` | Supply a stable midpoint from the CPU, then continue the ordinary search |
| `pivot_pair` | Supply the stable midpoint, then pair up to two rounds |

Each paired round needs three valid entries. The original loop handles the remainder, including empty tables. The shorter chain costs one extra key read per pair. Limit the pairs near the top to share more of those reads between nearby lanes. The actual balance depends on occupancy, compiler scheduling, table size and address locality. No extra GPU storage or CPU table construction is needed.

This path requires `compiler-trials` without `continuation`, native Windows, `LARP_RT=hardware` and `LARP_NO_MODS=1`. Keep the joint and decode comparison overrides absent. Check the selected mode in the startup log and reject a fallback for timing. A missing source anchor, compile failure or rejected pipeline retries the original shader. The alternate pass uses the same roots, dispatches, ordering, visibility masks and outputs. It compiles at device setup, outside prepared title programs and saved pipeline identities. Keep the same cache for a paired comparison and verify a separate warm restart.

The [focused checks](check-experiments.md) include a private WARP test that compiles all six paths directly and repeats the two pivot paths with partial root updates. It checks the full instance descriptors, missing-name counts, position offsets and untouched padding for 26 tables, from empty to 65,535 entries. It includes zero names, hidden duplicates, mixed high and low halves of addresses, four input alignments and a partial final group. This exercises conversion only. Check actual ray tracing and motion on NVIDIA and AMD separately.

For separate diagnostics use the existing `VODKA_TEST_INSTANCE_TIMES=1`, `LARP_CARD_TIMES=1`, `LARP_EVIDENCE_TELEMETRY=1` with a valid inventory and hardware RT. Compare complete timestamp intervals on the same queue with similar table sizes, instance counts and repeated-array waits. Reject missing or truncated intervals. Do not combine queue times into a predicted frame gain. Alternate capture-free runs with timing diagnostics off and inspect images and motion separately.

### A stable midpoint in the current binding

An earlier simulation loaded several search keys for each group. That reduced dependent reads for a diverse set of requests, yet also fetched keys that a group with one repeated address never needed. The two pivot modes instead pass the first key through the existing [root constants](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-constants-directly-in-the-root-signature). They add no group barrier, root parameter, descriptor or GPU allocation.

Take the title address of the middle row before the CPU arrays can be reused. The table stays in order when a pending build is hidden. Its row can change at submission or during a fallback upload. If the midpoint itself is pending, keep the ordinary four words. The same applies to an empty table, a zero key or any field that does not fit. Use the ordinary words whenever the original shader was installed, even after a trial compiler or pipeline failure.

The alternate shader treats word four equal to zero as ordinary input. Otherwise the upper four bits of the first word carry the input byte offset, the second word still carries the table length, and the last two words carry the midpoint key, with one added to the high half. An all-ones high half declines encoding. A strict comparison takes exactly the original first step. The final table read still supplies the GPU address and position offset. The paired variant only groups later probes when the midpoint was usable.

An isolated model checked 272,400 parameter combinations and two searches on each of 250,000 generated ranks. The resulting positions matched the original. The model counted the search loop's key loads and dependent rounds. It excludes the final descriptor read and hardware effects such as cache sharing, branching, compiler scheduling and register pressure.

| Method | Key loads | Dependent table rounds |
| --- | ---: | ---: |
| Ordinary | 4,153,977 | 4,153,977 |
| Pivot | 3,945,579 | 3,945,579 |
| Pivot and paired probes | 4,362,340 | 3,528,818 |

These counts depend on the distribution of table sizes and pending midpoints. They do not establish an FPS gain. Track eligible calls and fallbacks separately. Check alternating ordinary and encoded dispatches, repeated tables, position offsets, hidden names and the existing partial input writer. No change to the title shader cache or its compatibility keys.

[Check which conversion commands actually carried an encoded key](check-experiments.md#confirm-the-paths-each-command-uses) in a separate diagnostic run. Require repeated use across samples before attributing a change to that shader. Check backing-map traffic separately when combining it with the CPU table trial.

## Building live instance tables on the CPU

Rebuilding a ray tracing snapshot visits the map of bottom-level structures while holding its read lock. Many entries can share one buffer. The original path hashes each buffer identity, builds two CPU arrays, then discards those arrays after an upload unless diagnostics needs them. `LARP_RT_INSTANCE_TABLE` controls an experiment under the same startup restrictions as [instance search](#searching-the-ray-tracing-instance-table).

| Value | Scope |
| --- | --- |
| Unset | Original map and fresh vectors |
| `recent` | Track the last two distinct buffer identities in this walk. On the third distinct identity, seed the complete map before looking up further buffers |
| `arrays` | Reuse bounded, empty CPU vectors after successful upload |
| `combined` | Enable both, subject to the same ownership checks |
| `adaptive` | Pause the two comparisons for long runs of new resources |
| `guarded` | Use the adaptive check together with array reuse |

The first two resources establish the inline entries. After eight consecutive misses against this pair, the adaptive path uses the full map directly. A previously held identity in that map resumes the shortcut on the same walk. A fixed timeout can miss the start of a new cluster. Compare new identities, alternating pairs, repeated three-buffer cycles and transitions into shared slabs separately.

Always retain one reference per distinct resource in first-use order. Compare the entire pointer, including the upper bits. Every walk begins with fresh identities. The complete map stays authoritative after overflow. All per-structure leases, spans, offsets, submission checks and pool guards remain intact. Equal GPU addresses cannot substitute for equal resource identities.

One cache writer owns two pairs of vectors. Small tables can use up to 4,096 entries and larger ones up to 32,768. Larger requests bypass both pairs. The idle storage bound is 720 KiB per cache, with no additional video memory. Round new requests up to 256 entries and decline reuse beyond 512 excess entries. This limits extra CPU capacity over the original request to 10 KiB if the upload fails. Keep the actual arrays on failure for per-list fallback and in diagnostics for CPU validation. Stale cache retirement carries the spare capacity with it. No prepared shader, persistent pipeline or disk cache changes.

The [Windows checks](check-experiments.md) cover repeated identities, collisions in the low bits, first-use order, stale retirement and separate fallback arrays. The isolated WARP resource check walks three real test buffers with a simulated upload callback and canceled producers. The shader readback is a separate check. Compare the CPU work with the original and alternate GPU search paths. Check memory retained between scenes, upload failures, table rebuild frequency and frame tails. Include cold workloads with many distinct resources. Extra comparisons can cost time if most buffers are unique.

## Planning CPU snapshots before GPU writes

CPU mirrors need a snapshot of the original bytes before the GPU writes them. Several declarations can overlap. Recopying an earlier part can lose the bytes needed for a later comparison. Closed ranges stop refreshes but do not cover a snapshot until promoted. Keep every declaration and the existing flight counts.

With `compiler-trials`, without `continuation`, with `LARP_NO_MODS=1` and no joint profile, compare `LARP_SNAPSHOT_RANGES` as follows.

| Value | Pending range handling |
| --- | --- |
| Unset | Original range subtraction with a fresh vector for every overlapping declaration |
| `inline` | Subtract directly from ordered gaps. Hold four gaps inline and spill for larger sets |
| `bounds` | Also skip a scan when the entire new range lies outside the extent of prior declarations |
| `check` | Compute both the bounded plan and the original. Report a mismatch and always issue the original |

Extents include closed ranges and can be wider than needed after partial retirement. That can only cost another scan. Complete retirement resets the extents. Keep separate ranges on both sides of an empty interior cut. The same existing lock protects planning and publication. No new locks, GPU work, snapshot bytes, driver inputs or cache identities are required. Card-only writes keep their original path.

Run [focused checks](check-experiments.md) and an unscored `check` session before timing. Any mismatch disqualifies the experiment. Inspect snapshot bytes, phase time, copy-back races, overlapping flights, closed-to-written transitions, in-order and reverse streams and partial retirement. A saving in temporary range allocations says nothing about how many GPU buffers were made. Compare `inline` and `bounds` separately if a broad range repeatedly overlaps many smaller ones.

## Returning GPU writes to CPU memory

After a wait, comparison coalesces touching or overlapping views of the same CPU mirror and keeps isolated empty ranges. The relay compares once across the landed flights and ignores empty ranges. Both still release the original declarations per flight, including card-only and separately closed ranges. No comparison may cross a gap, reuse another owner's bytes or end a later flight's hold.

In a no-mods trial with no joint profile, compare `LARP_SNAPSHOT_RETURN` under the same conditions as [snapshot planning](#planning-cpu-snapshots-before-gpu-writes).

| Value | Behavior |
| --- | --- |
| Unset | Rebuild the lists and use the original comparison paths |
| `borrow` | Borrow the relay declarations with at most one nonempty flight. Reuse the release list only when the flight has no closed groups |
| `join` | Borrow ordered disjoint spans, merge ordered overlaps into the output and sort unordered spans in scratch space with eight inline slots |
| `combined` | Apply both choices |
| `stream` | Also try merging long, unordered declarations as they arrive. Fall back to sorting after four disjoint spans without a merge or when a ninth slot would be needed |
| `check` | Check borrowed owners, both span rules and the streamed variant against the originals. Always perform the original operations |

Start with [focused checks](check-experiments.md). Run both snapshot checks together before timing. Test interleaved views that collapse to a single span, empty spans, late bridges between spans and disjoint reverse streams. A failed streaming attempt adds work before sorting. Inspect comparisons, changed bytes, open ranges, duplicate releases, card-only coverage, held snapshots, later flights and gaps. Reject any new race or mismatch. Compare return and submission time separately with single-flight, mixed and saturated workloads. Preserve the same buffers, fences, completion order, driver inputs and cache identity. Savings in temporary CPU lists alone cannot establish frame rate or available video memory.

## Collecting CPU comparisons in scan order

For CPU-side comparisons, the existing worker pool compares each 64 KiB piece with a snapshot. Each job appends its results under a shared mutex. Sorting then restores scan order. With `compiler-trials`, without `continuation`, in no-mods mode with no joint profile, compare these `LARP_SNAPSHOT_SCAN` settings.

| Value | Result collector |
| --- | --- |
| Unset | Original append and sort |
| `fenced` | Use the original collector with the same overlap protection as the other scan trials |
| `slots` | Keep one 32-bit mask per part. Publish it at an assigned index and expand changed pieces in the original scan order. Direct output for a single job |
| `check` | Feed both collectors from the same comparisons. Log disagreements and use the original result |

### Overlapping writes during comparison

The relay can still be looking at an older submission when a later one writes the same CPU mirror. A [Rust slice](https://doc.rust-lang.org/std/slice/fn.from_raw_parts.html) requires stable bytes. A [mapped resource](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12resource-map) alone does not order CPU and GPU access.

All three scan trials check active writes to that mirror before planning. For intersecting shader writes, wait for the last submission that holds those bytes, including ranges closed by a copy. Recheck the line before planning after a wait. Do not wait with a list, snapshot or range lock held. A dirty pending page that could change both inputs uses the existing settle and write-watch retry. GPU-only comparisons keep their own path. This protection can introduce waits and change the outcome of conflicting title writes. The ordinary path stays unchanged.

Run the same scene with the switch unset, then `fenced`, `check`, then `slots`. Compare `slots` to `fenced` to isolate collection time. Compare each to unset for total effect. Record added read and stale waits, stale pages, relay activity, comparisons, visual motion and frame tails. Stop on a new race, missing output, device removal or an unaccounted ordering change. Simulation cannot prove device ordering.

#### Preparing the ranges to wait for

All scan trials now combine adjacent and overlapping declarations in the order encountered. The planner keeps every original list occurrence. The wait check alone uses the combined ranges. A reversed sequence can be flipped once. A change of direction in a small set uses ordered insertion. Beyond 16 ranges, a change of direction selects the original sort and merge on the reduced input. Empty ranges stay empty. Only a single mirror's writes are combined at a time. Reuse scratch within the submission thread and release it above the ordinary 256 KiB retention limit.

With `check`, also rebuild the original sorted union independently for each mirror. A disagreement logs `snapshot wait range mismatch`, increments the diagnostics mismatch counter and uses the original union. Check the raw log even with diagnostics disabled. Any disagreement invalidates the run.

The first simulation still sorted 598 of 600 descending batches. After handling both directions, the model matched the original union on all 390,625 ordered four-write inputs with endpoints from 0 through 4, including reversed endpoints. It also matched 4,200 larger batches with 2,109,986 nonempty input ranges. Of those, 653 batches sent 329,904 ranges to the general sort. Sorted, descending, repeated, sparse ascending and short repeated blocks needed no general sort. The counts exclude the cost of insertion, comparisons and memory movement. They do not predict CPU or frame time.

A separate model compared the last relevant submission against an exhaustive overlap test across 40,000 submissions with 5,104,610 write declarations. The target agreed in all cases. Treating disjoint spans as one, dropping all but the first span, including an ineligible mirror or ignoring ownership each caused discrepancies when deliberately injected.

The isolated WARP check uses mapped resources, real `Step::GpuWrite` values, flight tracking, repeated lists, aliases, completion and snapshot refresh. It substitutes a local completion callback for the global relay and submits no GPU commands. Verify the live relay and its timing separately on both hardware families.

A job can contain many parts. Each part covers at most 1 MiB, touching up to 17 pieces with an unaligned start. The mask reserves an invalid value so an unpublished result cannot silently look unchanged. Only the returned list is compacted. The checks never re-read the live data to simulate a second instant. The comparison width, bytes, ordering, worker count, snapshots and GPU work are unchanged. No cache invalidation is needed.

Run the [focused suite](check-experiments.md) including empty, unaligned and many small views. Start with all three snapshot checks. Inspect open ranges, copy-back races and changed bytes. Compare scan time and pool waits for both submission and relay threads, dense versus sparse changes, small jobs and peak CPU memory. Slots retain the job descriptions through result assembly and use four bytes per part plus the job index list. Reduced locking does not reduce the volume of data compared. Keep checking separate frame times and visual output.

## Grouping small graphics heap uploads

The fed heap receives CPU writes before the game can read them. The copy planner keeps only the last write to each destination byte. With the existing `LARP_HEAP_SCATTER=1` path, aligned copies go to a compute shader on the graphics queue, grouped by source. Every 16-byte entry contains two offsets, a length in words and a spare word. One shader group of 64 threads handles one entry, even if it has only three words.

With `compiler-trials`, no `continuation`, no joint profile and `LARP_NO_MODS=1`, compare `LARP_HEAP_SCATTER_GROUP` *only after measuring the original scatter path*. Setting the group option alone does not enable scatter.

| Choice | Scheduling |
| --- | --- |
| Unset | Existing one-word shader |
| `vector` | Longer copies use up to four words per lane, with scalar tails |
| `uniform` | Also let up to 16 copies share a group, limited by the longest entry on each page |
| `mixed` | Allow different widths within a page. The spare word indexes each group's first entry and width |
| `bucket` | Group similar sizes within the same source page before selecting widths |
| `split` | Divide the page into at most two runs and encode the split in existing constants |
| `fill` | Fill spare capacity with shorter copies and reuse the mixed shader |
| `bands` | Send the same five group boundaries directly, with the last one implied |

The `split` trial addresses the extra table read in `mixed` and the sort in `bucket`. It counts five size classes and tries four cut points. If splitting saves at least one eighth of the groups, it exchanges misplaced entries between two runs. Otherwise it uses one width. A table of 16-byte entries indexed by 32-bit byte addresses needs at most 28 bits for an entry index. The other four bits hold two widths. The length and cut point use 16 bits each in the second root constant. The shader stops the last group of the first run at the cut point. This avoids overlapping the second run. A page with many different sizes may still need more groups than `bucket`. Compare both on the same input, including CPU preparation and GPU time.

The `fill` and `bands` trials first reserve room for the longest copies. If the last group of each size class has space, a shorter copy can occupy it. The CPU uses the resulting five ranges to swap only entries that are too long for their assigned group. It keeps the uniform layout when savings are below one eighth. Both schedules share this planner and keep the same dispatch count. Compare them on exactly the same page sizes.

* `fill` writes one index into the existing table per packed group and uses the mixed shader.
* `bands` passes four 16-bit group boundaries in two additional [root constants](https://learn.microsoft.com/en-us/windows/win32/direct3d12/using-constants-directly-in-the-root-signature). The helper's root signature grows from eight to ten [32-bit words](https://learn.microsoft.com/en-us/windows/win32/direct3d12/root-signature-limits). The shader calculates the entry offset directly. Extra integer instructions and the larger root can cost more than the saved lookup.

The software device check covers the eight normal paths with protected gaps. It also records two separate probes that write each entry's group and width into a reserved word. Compare against a reference that orders copies by length. A correct payload alone cannot detect a redundant loop that still writes the right data.

Each page retains the [65,535 group limit](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-dispatch). The mixed index needs at least a one-eighth reduction in groups over a uniform schedule. Skip sorting when the best possible packing falls short. Long entries use a full group. Only final disjoint spans can change order. Unaligned copies retain the original byte path. All source buffers, destinations, alias barriers, upload table size, resource lifetimes, queue waits and dispatch counts stay the same. [Vector loads](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-byteaddressbuffer-load4) and [stores](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/sm5-object-rwbyteaddressbuffer-store4) need word alignment. The last one to three words never use an out-of-bounds vector.

The helper compiles at runtime with the existing shader compiler. Failed compilation or pipeline creation selects the ordinary shader with its ordinary constants. If that fails, the existing copy queue fallback remains. The trial needs no additional runtime and keeps the same title shader cache and preparation keys. Warm helper pipeline creation separately.

Run [focused checks](check-experiments.md). Run the isolated `scatter_mixed_writes_reach_raw_and_element_alias_in_both_send_modes` test on native devices with the D3D12 debug layer and heap scatter enabled. Compare the default copy queue, original scatter, then each grouping choice. Keep the scatter setting and gap policy fixed for shader comparisons. Record the active shader, CPU planning cost, groups, upload bytes, queue time, waits, frame tails and separate matched visuals. A smaller group count can lose to extra indexing or sorting. Treat fallback and inactive paths as separate results.

## Merging CPU and GPU changes

When the CPU and GPU modify the same buffer, the relay must preserve edits made by the game between changed runs. It compares bytes, writes the GPU's changes into private scratch space and later stores only the required runs. A separate submission path asks whether CPU edits fit a shared budget for a card copy. It cannot apply part of an over-budget page. The normal settle and write-watch retry must handle that case.

Use the protected comparison workers for both arms. With `compiler-trials`, no `continuation`, no joint profile and `LARP_NO_MODS=1`, set `LARP_SNAPSHOT_SCAN=fenced` or `slots` and keep it fixed. Compare the following `LARP_SNAPSHOT_MERGE` choices.

| Choice | Behavior |
| --- | --- |
| Unset | Collect whole lists of differences and reserve the temporary page up front |
| `lazy` | Wait until the first stale span needs a read, then reuse one 64 KiB page for this merge |
| `bounded` | Finish each changed run but stop as soon as one would exceed the remaining budget. Discard that page's staging list on refusal |
| `stream` | Feed complete GPU changes directly to the merge of private scratch bytes. Retain the original list of pending stores |
| `combined` | Use all three changes |
| `check` | Also compare against scalar results before publishing. Use only in a separate correctness run |

With 512 ranges left, a synthetic 64 KiB page of alternating bytes can reject the 513th range after 33 blocks of 32 bytes. The original scan builds all 32,768 ranges. A whole-page change is one range and still requires reading the entire page. This example describes work on CPU memory. It does not predict a frame rate or GPU memory savings.

Keep the original retry, snapshot, failed-store and page ownership rules. Verify offsets on disjoint and adjacent updates, writes that the game already contains, partial pages, overlapping submissions, late returns and an exhausted budget. Compare the ordinary protected run, individual options and combined results with the same scene, queue settings and driver. Record pages, run counts, settle reasons, submission and relay times, allocations, frame tails and a separate visual review. No changes to game shaders, preparation keys or the driver cache.
## Ray tracing transient buffers

Recording a hardware ray tracing build uses separate scratch, decoded input and instance pools. A take or a return can revisit the same budget sample and repeatedly drain all three pools while they are empty. A full pool can also keep rejecting the same small size even when several larger spares sit idle.

These are process-start choices for native Windows with `compiler-trials`, without `continuation`, with `LARP_RT=hardware` and `LARP_NO_MODS=1`. Leave the joint and earlier decode controls absent. Omitting `LARP_RT_TRANSIENT_POOL` keeps ordinary pooling. Its existing off values still disable pooling.

| Value | Work enabled |
| --- | --- |
| `combined` | All three paths |
| `locks` | Sample and empty checks |
| `sample` | Reuse the thread's immutable memory figures only within the original frame, sample id and 50 ms window |
| `empty` | Skip a repeated pressure drain after detaching all three pools under the lock |
| `borrow` | Let a repeatedly refused small request use one idle duplicate in the same pool |

A local sample cannot extend the shared deadline. Unknown or zero budgets go through the existing locked path. Pressure, headroom and the size class of the card are still consulted. Placements, reservations and the operating system's budget are untouched. Under pressure the pool limit stays zero. Every possible insertion invalidates the empty hint under the pool lock, including a return racing a release. Detached buffers are released outside that lock.

A normal fit always wins. Eight alternating misses and refused returns of the same rounded size in a full pool qualify a repeated request. An intervening take, a mismatched return or an ordinary hit breaks that sequence. The smallest qualifying oversized spare must have a duplicate. Its size cannot exceed a quarter of the per-kind limit, the sum of qualifying refused requests, or the placed request plus 512 KiB. The whole capacity leaves the pool and follows the original list lifetime. A separate ticket allows at most one such loan per kind, including across drains, replays and cancellation. When a loan overlaps other activity, both the original spare and a smaller return might have fitted. In that case leave room for one matching smaller return for at most 64 subsequent return attempts. This holds no resource and expires on a drain. The normal return limits still apply. There is no promise of lower peak memory when other builds overlap.

For the [paired checks](check-experiments.md#comparing-rt-pool-work), include quiet scenes, a size change, alternating short and long builds, concurrent returns, a sustained low budget and recovery. Repeat on physical 8 GB and larger cards. Compare GPU memory and host memory separately. Inspect matched frames and motion, especially for stale geometry, missing reflections, shadows and texture detail. Keep scored runs capture-free. These trials change no shader code, offline preparation, root signatures, cache keys, cache format, graphics settings or player defaults. Verify a warm restart independently.

## Searching free buffer space

A pool picks the fullest heap that can satisfy a request. Within a heap it uses the first suitable run in address order. A fragmented heap can have enough free bytes in total and still reject repeated requests. A second walk after an upload can visit those same holes to decide whether to refill.

Use `LARP_BUFFER_HEAP_SEARCH` in a native Windows `compiler-trials` process without `continuation`, with mods disabled and the joint trial absent. Omit it for ordinary allocation. The `bounds` option remembers an upper bound on individual free lengths after a failed search. The `prefix` option can skip earlier holes on trees with at least six runs. Use `search` for both. The `refill` option counts how many complete 32 MiB pieces the separate upload runs can supply. Use `combined` for all three.

A cut shortens a free run and can only move its start right. On a return, remove each absorbed neighbour from the refill count and add the complete joined run once. Raise both relevant bounds with that final width and the actual left edge. Equality can fit and must be searched. After a failed seek, the bound still covers everything before the saved offset. A released heap takes its search state with it. A new heap in the same slot starts from its own remaining space.

All changes stay under the original per-kind lock. The ordered free map, selection tie rules, placement granularity, growth limits, refill threshold, low-memory checks, worker counts and release ownership stay the same. The switch does not affect preparation, shader identity, cache format, game settings or defaults. Use the [paired checks](check-experiments.md#checking-buffer-heap-work) and time a separate build without diagnostic walks.

## Sharing a block across decompression workers

An admitted file-to-buffer request can miss the RAM cache just before another worker publishes the exact block. The existing consumer can check for a new publication before reading the file and again before decoding. The complete control now requests those same two checks, so the comparison can isolate work after the output allocation.

| Trial value | When to look again |
| --- | --- |
| `standard` | Before the read and before decompression |
| `fresh` | Both standard checks and once after a fresh output reservation |
| `ready` | Both standard checks and once after any successful output reservation, including a borrowed spare |
| `recover` | The same checks plus a nonblocking probe before releasing the cache after a failed output allocation. Allow a pressure refusal to retry at an existing checkpoint. |

Use `LARP_INFLATE_PEERS` on an unmodified experimental build with `LARP_NO_MODS=1`. Joint replay and the continuation package keep their original selection. Leave split record promotion off. The lookup excludes memory sources, writes to title memory, other codecs, verification mode, pressure and requests outside the existing cache limits.

A changed publication number permits a nonblocking probe. It cannot supply data. The cache must match file generation, archive offset, compressed bytes and requested size, and the decoded prefix and full capacity must fit. Recheck pressure with the shard locked. Contention keeps the ordinary path. The lock is gone before writing the destination. A late hit returns a borrowed spare subject to the release generation, drops unused fresh storage and copies exactly the verified prefix. The ordinary write fills the remainder with zeros. Skip the second decode and disk promotion. A failed read always returns its original failure. Without a verified peer the same release, single allocation retry and error path apply.

Recovery mode retains a single reference to an already decoded result through the existing release. The release still runs once. It can clear every cache entry, including the retained block, before the destination copy. Never store the result again. If a previous checkpoint encountered pressure, skip another shard lookup while pressure remains active. Recheck under the lock before accepting data. There is no sleep, polling loop, second read or new worker. The recovery check can only run after the original miss and a successful read.

The allocation fixture simulates capacity overflow in an isolated process. It publishes from a second request before that failure. The ordinary and recovery cases must each issue two reads, sweep once and produce identical destination bytes. Require two decodes in the ordinary case and one with recovery. Verify the swept entry is absent, the held prefix was copied, and any remaining destination bytes are zero. Recheck out-of-memory errors, pressure returning under the lock, a busy shard and a replacement file generation. Never exhaust real memory to force this path.

The forced overlap fixture publishes from another request after the consumer has reserved output. The two-check control must perform two reads and two inflations. The extra check must perform two reads and one inflation with the same final image. Repeat the short-read and truncated-file fixtures to verify that a completed peer cannot conceal a failed read.

This leaves the codec, persistent record layout, shader identity, preparation inputs and player settings unchanged. Review the [worker comparison](check-experiments.md#checking-concurrent-decompression) and verify a warm restart.

## Preparing root signatures

Many pipelines can use the same root signature. Each query constructs an exact key from device, flags, ordered parameters and static samplers. The ordinary path allocates new arrays for every nonempty key. Two workers that miss together may also serialize and create the same signature before the cache chooses the first completed result.

Use `LARP_ROOT_LOOKUP=scratch` for local buffer reuse, `probe` for the extra check after serialization, or `combined` for both. Leave it unset in the control. The experiment requires native Windows, `compiler-trials` without `continuation`, hardware RT, mods off and no joint override. No new runtime, launcher option, driver package or offline cache file is required.

Each compiler thread keeps at most one empty parameter buffer of capacity 64 and one empty sampler buffer of capacity 32. Every field is rebuilt from the current description. Longer requests use the usual allocator. On a miss, an oversized buffer is emptied into an exact-size allocation before insertion. That extra allocation counts against the reuse savings. A cache hit can return only storage with no retained elements or driver references.

A worker snapshots one of 128 publication counters during the first miss under the cache read lock. The slot depends on the numbers of parameters and samplers and the signature flags. After successful serialization, a change lets the worker try the shared cache once more. A collision cannot authorize a hit. The same device and full original key must match under a successful read lock. Contention, overflow that hides a change, and a publication after this check all use the ordinary creation and final insertion. Failed serialization and creation still reach the caller. No lock is held across serialization or creation. A hit here still paid the cost of serialization.

Compare the [layout counts](check-experiments.md#reading-root-layout-activity) and startup time independently of in-play frame timing. Opening a previously prepared pipeline does not necessarily issue a new layout query. This can help preparation even if it has no effect on a warm walk. Use isolated processes and both full preparation and a warm restart. Check that the normal and trial paths preserve root descriptions, blob identity, first use, driver errors, matched frames and motion on both vendors. The flags, serializer, shader inputs, prebinding, command lists and persistent cache format are unchanged.

## Texture allocation lookups

The host asks for the size and alignment of a proposed texture, sometimes twice to try the smaller alignment. The ordinary allocation cache discards its entire table on the next valid miss after reaching 16,384 entries. That work happens while holding the writer lock. Every later hit also takes the shared lock.

Use `LARP_TEXTURE_INFO_REUSE=local` for two recent answers in each of 16 slots per worker, `rolling` to change eviction and `combined` for both. The control leaves the variable unset. Keep the normal `LARP_TEXTURE_ALLOC_INFO_CACHE` enabled. This needs the native Windows compiler trial without continuation, with mods off, hardware RT and no joint override. A disabled allocation cache disables the trial. No external software is required.

A worker compares the allocator serial and all eleven fields of the description, including alignment. A different device bypasses the trial cache. A device query happens outside the map lock. An invalid answer is returned to the caller and never stored. Neither the table nor the worker retains a texture, a descriptor handle or a GPU allocation.

The rolling index stores pointers to map keys under the existing lock. It consumes 128 KiB plus bookkeeping on x64. Worker storage uses at most 2,304 bytes per thread in this trial build. Replacements choose one unvisited slot at a time. Shuffling the unvisited slots breaks a repeating cycle just over capacity. Limiting the shuffle to those slots lets a completely new working set displace the old one after one turn. A second worker publishing the same description cannot displace an unrelated key. Failed index setup keeps ordinary eviction. A failed replacement leaves an available slot and returns the valid driver answer.

Use [the texture allocation counters](check-experiments.md#reading-the-texture-allocation-counters) to check the exercise actually happened. Compare equal cold and warm routes, streaming tails, allocation failures and the separate native detail check. Verify the same sizes and alignments, requested texture levels, motion and matched frames. This affects CPU lookups only. Placement, pool policy, uploads, mip selection, shaders and persistent cache files are unchanged.

## Texture budget queries

The [D3D12 Memory Allocator](../../crates/larp-gpu/d3d12ma/D3D12MemAlloc.cpp) tracks block and allocation bytes separately from its estimates of system usage and budget. This trial changes two call sites in the bundled allocator and its texture shim. The original implementation and notices are credited to Advanced Micro Devices, Inc. The experiment adds no runtime dependency or persistent shader data.

Select `LARP_TEXTURE_BUDGET_READS=totals`, `pages` or `combined`. Use a native Windows independent compiler trial with hardware RT and mods off. Leave this variable unset in the control. The renderer, growth policy, pool limits and texture choices stay the same.

- The texture shim reads only local block and allocation bytes. The totals path samples those same atomic counters and uses them directly if the allocator has no pending budget refresh.
- A fixed-size page request that forbids growth cannot use a free-memory estimate to create a block. When the request permits growth beyond the allocator's free-memory estimate, the usual size check accepts either way. The pages path omits the calculation only for those cases, and only when no refresh is pending.
- Other requests retain the full budget query. A pending refresh, including one still pending after a failure, always uses the original query. Frees and other allocator budget consumers retain their original code. No snapshot is kept from a prior request.

The WARP check runs four modes in separate test allocators. After each placement and release it compares the two consumed counts with a full budget query. Run the separate hardware checks with memory pressure and with ample space. Review [the counters](check-experiments.md#reading-the-texture-budget-checks) and long frames around stream bursts, together with texture quality, peak card memory and allocation failures. A reduced count of full queries does not establish that a frame finished sooner.

### Skipping impossible texture placements

The independent compiler trial extends the bundled AMD D3D12 Memory Allocator. The work stays under the block vector's existing write lock. The ordinary build keeps its original search. No new library or runtime is required.

| `LARP_TEXTURE_BUDGET_READS` | Work performed in addition to `combined` |
| --- | --- |
| `audit` | Predict a miss, run the original search and keep its result. Reject the diagnostic if any predicted miss succeeds. |
| `exact` | Remember each exact size that failed in a given unchanged block. |
| `masked` | Also mark sizes above the block's current free byte total as impossible. |

Use the normal hardware ray tracing, no-mod and independent-run guards above. Run `audit` with diagnostics first. The comparison needs both fragmentation and a return to a previously tried heap. If no predictions were checked, the test is inconclusive. Compare `combined`, `exact` and `masked` with equal work after this check. Leave the mode unset in the original control.

Each block owns one 64-bit value. A bit can cover only a single multiple of 64 KiB up to and including 4 MiB with 64 KiB alignment. Only the fixed-size custom TLSF pool's minimum-memory strategy qualifies. The no-growth bit can differ because growth happens after the scan. Every block allocation or return clears remembered fragmentation, including changes from other request types. The optional capacity check sets only bits above the current total free bytes. The code never infers that a larger request must fail merely because a smaller search failed. Reordering moves the block and its record together. New blocks start clear.

The WARP fixture fills a fixed 8 MiB heap, repeats the full-heap miss and returns every other MiB. Two attempts for 2 MiB must still fail. It frees the intervening MiB and requires the same heap to accept a 2 MiB allocation. It checks all four modes and distinguishes actual skips from shadow lookups. It does not submit a frame.

Check CPU allocation time, heap growth, committed allocations, evictions, card usage and the 1% lows on both vendors, including an 8 GB card. Retain the same texture choices, workload, ray tracing and shadow settings. Reject any prediction error, visual difference, extra growth or worse frame tails. A lower search count alone cannot establish an FPS gain or reduced VRAM use. Shader translation, pipeline identity and persistent caches are unchanged.

## Looking up sparse heap ranks

When texture compaction runs, the handle scan normally checks each texture against the ordered list of sparse heaps. `LARP_COMPACT_LOOKUP=buckets` builds a fixed table before acquiring the lock. Every collision is resolved by comparing the complete heap ID in original rank order. Duplicate IDs keep their earliest rank and corresponding revision. The table borrows the snapshot for that scan only. It has no GPU allocations or references to resources. Lists outside the range of 8 to 64 entries keep the linear search.

`recent` reuses the preceding answer on an exact ID match, including a miss. `combined` enables both paths. The switch is private to compiler trials with native hardware ray tracing, no mods and no joint override. It does not appear in the launcher or F10. The continuation build keeps its ordered scan. There is no shader or cache format change.

The [diagnostic counters](check-experiments.md#checking-texture-compaction-lookups) compare each accelerated answer with the ordered search and return the reference answer. Drop any comparison with a mismatch. Time separate builds without diagnostics. Keep normal compaction pressure and limits in place. Check preparation time, frame tails, relocation counts, peak memory and allocation failures. Compare matched texture detail, ray tracing, shadows and motion with an unchanged control on both adapter families. A pass with no sparse scans cannot establish a benefit.

### Protecting the ordinary root lookup

The original root key and signature functions remain the continuation path. The private compiler trial binds its lookup locally at the pipeline construction call. A timing control with no mode uses the original function. A diagnostic control traverses the instrumented code so its counters remain comparable. Both use the same cache. The [compatibility checks](check-experiments.md#guarding-shader-cache-inputs) cover the source inputs and compare hits through both functions. The key, serialization format and driver cache policy stay unchanged. Rebuilding an executable can still change manifest identity.

## Reusing texture copy layouts

`LARP_MIP_FOOTPRINTS=exact` keeps up to 96 single-subresource layouts per worker in 16 sets. Each set holds two groups of three consecutive subresources with one common description per group. A replaced group starts with all presence bits clear. The table is limited to 8 KiB of CPU memory per worker. A hit requires the same device, all resource description fields and the same subresource. `layers` keeps the last successful layout only inside a batch. It can reuse it for another slice at the same mip of a supported single-plane 2D array. `combined` tries the batch first and then the worker cache. No texture, resource handle or uploaded content is retained.

The device supplies the layout and byte counts. The [Direct3D query](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device-getcopyablefootprints) adds the requested base to the placement. The [reference layout calculation](https://github.com/microsoft/DirectX-Headers/blob/main/include/directx/d3dx12_resource_helpers.h) uses mip and plane geometry for each slice. Keep padded pitch, unpadded row size and total bytes separate. Unsupported, planar, volume and multisampled inputs retain normal queries. Failed queries are never stored.

The compiler trial requires native Windows hardware ray tracing, no mods and no joint override. It does not alter mip choices, shaders, cache identity, the launcher or F10. Compare [diagnostics](check-experiments.md#checking-mip-footprints) with an unchanged control, including the software adapter layout checks. Each accelerated diagnostic answer is checked against a fresh device query. Use the device answer and disable the batch on disagreement. Test streamed transitions, compressed blocks, arrays, CPU readback and motion on both hardware families, including an 8 GB card. Check detail retention, frame tails, memory peaks and visual parity before considering defaults.

## Keeping smaller records for CPU readback

In the private compiler trials, `LARP_MIP_RECORDS=compact` keeps an independent CPU record of the upload offset, pitch and depth. Consecutive IDs starting at zero can index an array directly. Other IDs stay explicit in the original order. The queue retains every full footprint. The CPU reader still holds the buffer while using the mapping. A shared vector was considered, but holding a large capacity until the last user finished could increase memory use.

`reuse` fills the CPU request's temporary list in place. `scan` skips a previously read prefix only if the requested ID is above every ID in it. The earliest duplicate still wins and a missing slice still rejects the request. `bands` checks partial uploads for a consecutive run of slices at each level. Gaps, duplicates, reversed order and unrepresentable levels keep the original lookup.

`combined` enables all four paths. This switch has the same native hardware ray tracing, no-mod and isolation conditions as the footprint trial. There is no change to texture selection, shader identity, the launcher or F10. Compare [record diagnostics](check-experiments.md#interpreting-cpu-readback-records), byte equality, private memory peaks, upload lifetimes, frame times and matched visuals. Include transitions that leave submitted and queued textures in flight. Keep the graphics settings identical.

## Keeping a single reference per upload buffer

Each upload is still recorded, even if other copies share its source. Previously, the host collected one extra owning reference per copy. It kept only the first per buffer until the submission finished. The output of a GPU detile also retains a matching scratch allocation. Each duplicate paid for an extra reference and its release on the CPU.

Use a native Windows `compiler-trials` build without `continuation`, with `LARP_NO_MODS=1`, hardware ray tracing and no joint comparison. Set `LARP_UPLOAD_HOLDS` before launching.

| Value | What changes |
| --- | --- |
| Unset or 0 | Keep the original selection after cloning and read each distinct width. |
| `refs` | Select the first mip source and each first output before cloning, using a hash set. |
| `small` | Start the same selection with four inline identities. Transfer them all to the set when a fifth distinct buffer arrives. |
| `move` | Transfer the owned upload buffer directly when consuming a drained texture event. Keep the event with no upload empty. |
| `widths` | Omit only the local, unused width totals from grouping. |
| `combined` | Use early inline selection, direct ownership transfer and the reduced queries together. |
| `staged` | Include the combined work and return completed release bytes in steps. |
| `busy` | Also require the release queue to be at least half full before each early return. |

Source and scratch output lists remain separate, in first-seen order. Each list lasts one submission. All original operations own their resources throughout recording. A scratch output keeps the first matching allocation alive alongside its resource. An ordinary event hands over its owned reference after recording finishes, including when no footprint was available. A request with no buffer adds no owner. The submission notification, completion tracking, target invalidation and actual release budget are unchanged.

Diagnostics compare each admission against a separate set and keep the control decision. The release step checks the selected identities before passing the list to the existing retirement path. Any discrepancy invalidates the log. The WARP fixture checks distinct resources and ownership transfer, including empty events, repeated keys and a move beyond the inline capacity. It drops the original owners, inspects each retained width and identity, then releases the source list and rechecks the independent output list. It does not measure queue completion.

Compare a single upload, repeated copies in one arena, interleaved arenas, all-distinct uploads and a streaming burst under memory pressure. Include coalesced and separate submissions, partial textures, GPU detile fallback, missing textures and a repeated address on a later submission. Measure CPU command recording and retirement, queue waits, frame-time tails, host allocation peaks and device memory separately. Fewer references or queries alone cannot establish lower VRAM use or faster gameplay. Require matched frames, motion, a clean debug layer and a separate warm restart. This change leaves the shaders, preparation inputs and pipeline keys unchanged. A new executable can still affect the startup manifest.

### Returning space to the release queue

The release worker can spend time inside a driver's final resource release. The ordinary worker charges a whole group against its 64 MiB backlog until the last destructor returns. A caller whose next group cannot fit has to release it locally after leaving any protected scope. A driver delay at that point can delay the frame.

Keep the independent upload guards above. Run the same scene with `LARP_UPLOAD_HOLDS=combined`, `staged` and `busy`. Each of the latter two includes the same upload reference and width work as `combined`. Only the retirement of already eligible scratch chunks and constant slabs changes. The sender uses its normal queue with a single reservation for the whole group. The capacity, maximum batch count and rule for a single oversized batch stay in force. The queue cannot admit a new buffer on the strength of a destructor still in progress.

- `staged` returns credit in steps of at least 4 MiB once those destructors have returned. The last bytes stay charged until final cleanup.
- `busy` also requires at least half the backlog limit to be charged at the decision point.
- A target or over-budget signal stops further partial refunds for that batch. Single items, oversized groups, unrecognised batches and refused sends keep their ordinary accounting. The worker retains its device failure policy.

A released reference does not guarantee that a GPU allocation has left residency. Measure both the bytes still awaiting release and actual local memory. Inspect `released_by_callers`, slow release batches, creation stalls, memory pressure and the 1% lows. Include a retry at the 8 GB budget with the original texture detail. Watch for increased queued bytes if new work fills the available space. Keep the full-batch control whenever the additional traffic harms tail latency or memory. The change leaves fences, GPU commands, shader cache formats and persistent preparation inputs alone.

The focused tests pause a destructor, simulate pressure and nested admissions, check the pending-byte balance, and exercise queue refusal in a release scope. The separate WARP check retires real buffers through both typed paths without rendering a frame. Timing and motion comparisons still require hardware.
