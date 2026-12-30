# Check the combined experiments

Use one reviewed revision of the development branch. These checks are separate from the [Windows release build](../build-windows.md). The command runs in the foreground. It never starts the game or launcher, changes a player's settings, installs software or publishes a package.

## Off-device Windows checks

Use a clean Windows x64 worker with Visual Studio C++ build tools, the pinned Rust toolchain, the Windows SDK with DXC, Node 24 and D3D12 WARP. Use the same SDK as the [shader cache checks](shader-cache.md). Start without runtime, test or cross-compilation overrides. No game files, capture data, credentials or saved settings are required. Rust dependencies may need to be downloaded.

From the repository root, inspect the exact commands and then run the checks.

```powershell
node scripts/check-experiments.mjs --plan
node scripts/check-experiments.mjs --run
```

The first command only prints the plan and works on other platforms. The second uses two build workers and one test thread, finishing each stage before starting the next. It uses the lockfile. It neither dispatches a hosted job nor edits the repository's workflow settings.

| Stage | Required result |
| --- | --- |
| Diagnostic tools | 25 pipeline tests, 13 PresentMon tests, 87 counter reader tests, 23 comparison plan tests and 5 verification tests |
| Default | 47 GPU library tests and 41 streaming tests |
| Continuation | 60 GPU library tests and 41 streaming tests |
| Combined development build | 94 GPU library tests |
| Trial counters | 5 diagnostic tests for opt-in behavior, concurrent updates, scratch outcomes, dispatch routes and log layout |
| Ray-tracing sizes | 9 control tests, 16 trial tests and 19 diagnostic tests on the same cache and fallback paths |
| Pipeline first use | 14 continuation controls and 24 tests in each trial build |
| Indirect arguments | 22 continuation tests, 29 trial tests and 29 trial tests with diagnostics |
| Decoder upload space | Four range, reservation and refusal tests in each trial build |
| Decoder overflow hints | Seven collision, prefix, address and fallback tests in each trial build |
| Recording CPU storage | Seven reuse, oversized batch, failure and worker isolation tests in each trial build |
| Promoted constants | 14 continuation controls and 34 tests in each trial build |
| Command-list closes | 10 continuation controls and 18 tests in each trial build |
| Returning slots | 9 continuation controls and 15 tests in each trial build |
| Slab sizes | 11 continuation controls and 30 tests in each trial build |
| Heap upload groups | 7 continuation controls, 15 trial tests and 16 diagnostic tests |
| Merging CPU and GPU changes | 4 continuation controls and 9 tests in each trial build |
| Comparison workers | 9 continuation controls and 22 tests in each trial build |
| Returning GPU writes | 5 continuation controls and 12 tests in each trial build |
| CPU snapshots | 6 continuation controls and 11 tests in each trial build |
| Live instance arrays | 6 continuation controls and 15 tests in each trial build |
| Instance lookup | 5 continuation controls and 17 tests in each trial build |
| Texture selection | 5 GPU tests and 4 Play binary tests in each trial build |
| Translator queue | 10 continuation controls and 18 tests in each trial build |
| Fed snapshot planning | Five continuation controls and 20 tests in each trial build |
| Triangle copies | Fifteen tests in each trial build |
| Barrier searches | 15 tests in the standard and continuation builds and 21 tests in each trial build |
| Ray tracing transient buffers | Three continuation controls and 14 tests in each trial build |
| Placed buffer search | Five continuation controls and eleven tests in each trial build |
| Shared decompression | Twenty-five tests in each of the ordinary, continuation and diagnostic builds |
| Root signature lookup | Two continuation controls, eleven tests and a WARP check in each trial build |
| Shader cache inputs | Five source checks in the compatibility integration test |
| Texture metadata | One continuation key check, eight tests and a WARP check in each trial build |
| Texture budget queries | Five tests and a WARP check in each trial build |
| Compaction ranks | Thirteen controls and twenty tests in each trial build |
| Texture copy layouts | Eleven controls, twenty trial tests, one more diagnostic check and a WARP check per trial build |
| CPU readback records | Eighteen controls and twenty-seven tests per trial build |
| Texture upload constants | Thirteen tests in each trial build and a second WARP run with diagnostics |
| Upload ownership | Nine controls, seventeen checks and one WARP run per trial build |
| Direct slab placement | 11 standard controls, 21 continuation controls and 28 tests in each trial build |
| Packed indices and quantised positions | Twelve tests in each trial build |
| Card refresh searches | Eight continuation controls and 15 tests in each trial build |
| Ray-tracing build order | Four continuation controls and 11 tests in each trial build, plus three resource selection checks in each trial build |
| Scratch ranges | One continuation control and six tests in each trial build |
| Submission boundaries | 12 continuation controls, 28 trial tests and 29 in diagnostics |
| Pipeline file reads and queue | 14 continuation controls and 28 tests in each trial build |
| Disk to RAM storage | The 13 checks included in each streaming suite also run with diagnostics |
| Pipeline ownership | Five new unit tests in each trial build, six existing controls repeated with diagnostics and a WARP test in each build |
| Bind timing | Two clock and selection tests under trial diagnostics. The [offline overlap checks](frame-experiments.md#which-slow-pipeline-calls-overlap-a-late-frame) use synthetic data. |
| Texture searches | Four tests and one WARP check in each trial build |
| Release queue | Eight continuation controls repeated in each trial build, eight additional unit tests and a WARP check per trial build |
| Command list warm-up | Four tests and one WARP check per trial build. The [list comparison](frame-experiments.md#warming-a-compute-pipeline-on-the-observed-command-list) uses separate private training logs. |
| WARP | Forty-three isolated runs. Verify the exact success message for each, including the texture upload, budget, layout, allocation and root signature comparisons in both trial builds. |
| Runtime | Cargo checks the CLI with compiler trials, trials plus diagnostics and continuation separately |

A successful run reports 2103 Rust test executions including repeated controls, 153 Node tests, three compile checks and `hardwareVerified: false`. The selector checks exact test names and totals, rejects skipped or missing tests, and stops at the first failure. Reproduce a failed stage with its listed arguments. Repair the failing path, repeat its focused tests, then repeat the complete command. Keep the outputs private.

The [queue test](buffer-experiments.md#check-queue-order-on-warp) uses CPU-controlled completion on two private fences and observes progress on direct and copy queues. The [software readback tests](frame-experiments.md#software-direct-readback) check actual Direct3D compute output against synthetic references when run on Windows. They do not perform ray traversal or measure frame rate. [Physical adapter checks](buffer-experiments.md) are separate. A passing development check gives no release approval.

## Check which trials did work

Use a separate, unscored `compiler-trials,diagnostics` build with the same switches as the trial and `LARP_LOG_TRIAL_COUNTS=1`. Keep this variable unset for performance runs. These counters are absent from a build without diagnostics. The release policy cannot enable them. They run only in the CLI process, without any background service.

Look for `VODKA trials v31` in the private log. A successful device preparation checkpoint and each periodic gameplay report emit cumulative, process-wide integer totals. Start a fresh process for each arm and keep each process log separate. Compare the latest totals in a log, never the sum of its lines. Each field is read independently. A worker can straddle two adjacent samples. A truncated log, missing sample or unfinished preparation needs another run. A zero means no observation by that checkpoint. It cannot prove a missing feature or a failure.

| Path | What the counts mean |
| --- | --- |
| Slab search | `SLAB_SEARCH` counts alternative heap searches. `SLAB_BOUND_SKIP` counts individual hole walks avoided using the upper bound. |
| Slab clears | `CLEAR_GROUPS` and `CLEAR_REGIONS` count native recorded groups and destinations. `CLEAR_UNSUPPORTED` and `CLEAR_DECLINED` count ordinary fallbacks on a fresh list of four to 128 destinations. The device capability check precedes individual destination validation. |
| Tight alignment | `HASH_TIGHT` counts accepted resources. `HASH_PADDING_BYTES` estimates cumulative alignment padding avoided. Check for an unsupported probe or a refused creation. |
| Pipeline reads | `BLOB_BORROW_BYTES` counts validated payload bytes used without a second copy. Unaligned buffers are copied. Driver cache acceptance is separate. |
| Geometry reuse | `RT_EXTRA_HITS` counts reused outputs beyond the four hot slots, including spill recovery. `RT_COMPACT` counts accepted smaller requests. `RT_REQUEST_REDUCTION` counts requested bytes avoided, even if a larger existing buffer is reused. Forecast hits are excluded. |
| Geometry recording | `RT_INDEX_ROWS` and `RT_POSITION_ROWS` count actual grouped dispatches. Each costs 48 upload bytes. `RT_GROUPS` counts indirect calls. `RT_DIRECT_PREFIX` counts the preceding direct calls. `RT_REPLAY_ROWS` counts staged calls replayed directly. Early room rejections, late reservation failures and missing signatures count phases, attempts and programs respectively. |
| Geometry inputs | `RT_TRACKED` counts incremental bindings. The word and SRV totals count unchanged inputs that skipped a write. |
| Root constants | `ROOT_INDEX_HIT` counts successful hints. `ROOT_GROUP_SCAN` counts grouped scans after the dense shortcut. |
| Pipeline holds | `PSO_REMEMBERED`, `PSO_PAIRED` and `PSO_ROOT` count bookkeeping shortcuts. The actual pipeline switches still take place. |
| Streaming | `INFLATE_INSERT`, `INFLATE_SPARE` and `INFLATE_EMPTY` count single-lookup inserts, accepted spare buffers and empty retirement locks avoided. Check `libdeflate filled fresh streaming scratch` separately for the cold allocation trial. |
| Paging | `PAGING_ISSUED`, `PAGING_PROBE_HIT` and `PAGING_EARLY_RELEASE` count timeline enqueues, reused independent fences and references retired early. Check ordinary fallback and driver refusals separately. |
| Texture uploads | `TILED_UPLOADS` counts recorded tiled uploads. `TILE_GROUPS_AVOIDED` compares dispatch groups with the row layout. Distinguish a row fallback within the trial from a pass that could not be created. |
| Single-record clamps | `CLAMP_CHECKED`, `CLAMP_ELIGIBLE` and `CLAMP_SINGLE` count regular checks, eligible selections and scalar selections. Packed arguments have a separate writer. `SPLIT_SCALAR` counts only packed records using the scalar shader, including its actual compilation outcome. |
| Split commands | `SPLIT_ELIGIBLE` includes observation. `SPLIT_PACKED`, `SPLIT_PREFIX` and `SPLIT_PARTS` count reservations written, long reservations and total requested parts. Only `SPLIT_GROUP_*` and `SPLIT_LATE_*` count issued batches. These keep each batch's size and chosen route in one field. |
| RT prebuild sizes | `PREBUILD_PROJECT` counts jobs that used address projection. `PREBUILD_COPIES` counts a full copy on a driver query, including required validation. `PREBUILD_AVOIDED_BYTES` counts temporary descriptor bytes skipped. `PREBUILD_KEY_NEW` and `PREBUILD_KEY_REUSED` count new and reused key storage in the larger pooled cases. These measure the new modes. Use the debug memo report for ordinary size hits. |

### Read a private trial log

With one completed plain-text diagnostic log containing the standard INFO targets, run the following offline command.

```powershell
node scripts/trial-report.mjs trial.log
```

The reader checks all 417 unsigned counters in every v31 record, beginning with sample one. It handles separate v30, v29, v28, v27, v26, v25, v24, v23, v22, v21, v20, v19, v18, v17, v16, v15, v14, v13, v12, v11, v10, v9, v8, v7, v6, v5, v4, v3 and v2 logs with 411, 406, 400, 394, 389, 382, 377, 368, 360, 353, 347, 337, 327, 317, 310, 293, 288, 267, 254, 244, 233, 225, 220, 199, 169, 145, 117, 86 and 67 counters. It also accepts a separate log from the v1 writer with 44 counters, validating and excluding its optional clamp and split summaries. Versions cannot be mixed. Earlier releases of the reader rejected those summaries as unexpected records. It rejects decreases, dropped-event notices, missing sequence numbers, mixed phases and unterminated lines. It can only cover the last complete sample in the file. Confirm normal exit separately. Use a single UTF-8 log up to 512 MiB, with lines no longer than 1,048,576 characters. Keep the original log private.

- `cumulative` shows the most recent totals. `afterFirstSample` subtracts the first checkpoint to help separate initial setup from later work. It is null for a single sample.
- `work` lists paths with observed activity. `fallback` lists paths with fallback observations, including modes that also did some work. In v2 through v31, `observed` lists paths with only checks or preparation counts and no recorded use or fallback. `unseen` lists switches with none of those observations. When a switch is unseen, check the requested value, feature set, adapter support and the workload.
- Counts and indirect upload bytes are decimal strings to preserve 64-bit integers. The report contains no source log lines, paths, shader names or device identifiers. Check only for evidence that an arm ran. Do not deduce which modes were selected from the counters.

Use these observations to choose focused follow-ups. Counts alone cannot establish saved time, peak memory, driver completion or output quality. The logging key already belongs to the runtime-only prefix. It changes no shader or cache format.

### Inspect ray-tracing build work

Version 8 adds `buildOrder` under each summary. The numbers describe CPU decisions made while preparing or recording commands. They do not count completed GPU builds. Check the three sections separately before attributing work to a combined setting.

- `waits` counts individual decisions in multi-build calls. `inline` and `runs` identify the two policies. `barriers` counts requested waits and `treeRows` counts decisions ending with at least one range set in a tree, including partially ordered batches.
- `targets.deferred` counts accepted rows that reached the final wait using the borrowed list. `skipped` counts whole lists whose selection was never needed. `selected` totals distinct resources visited in the resulting selections, up to 33 per list. `overflow` counts lists that reached 33 before appending scratch, staging and inputs. A later overflow may also cause a global barrier.
- `ranges` counts queries after initial scratch ownership checks, even if placement or recording fails later. `ordered`, `repeated`, `forward` and `backward` count successor shortcuts. `searched` counts a full lookup in an unordered list, including the first query. `afterMisses` and `short` count ordinary lookups after giving up on hints for the call or below the eight-row minimum.
- Each `checked` field counts comparisons using the original result. No active shortcut is credited for those comparisons. Any recorded mismatch or matching warning invalidates the whole diagnostic. See [build waits](frame-experiments.md#ray-tracing-build-waits) for the comparison arms.

### Separate recorded work from trial checks

Version 7 adds `details`. Each count is cumulative unless read under `afterFirstSample`. Use separate diagnostic processes for each choice. The same switch can have several alternatives, so check its detailed counters before attributing work to one setting.

| Section | Evidence to look for |
| --- | --- |
| `packed` | `blocks`, `words`, `refused` and `original` count nonempty packed index calls after recording the direct or indirect batch. `inputs` counts triangles supplied to those calls, including invalid triangles that the shader can later reject. Empty calls and output reuse have their own counts. An installed program alone has no recorded work. |
| `refresh` | `resumed` and `narrowed` describe searches consumed by the planner. `avoided` counts rows before the first match in resumed searches. `selected` counts rows offered in narrowed windows. A later ownership or stale check can still reject a copy. The four `proposed` counts describe only the checked alternative. Require a nonzero `checked` during a comparison and reject a mismatch anywhere in the log. |
| `files` | A validated pooled file contributes to `fresh` or `recycled`. Reused bytes include headers. A whole-stream retry increments `bypassed`. For a split pending table compare `empty` lookups with `locks` and `busy`. Lock operations include writers. The group can also show ordinary file borrowing. |
| `records` | `started` counts prepared store payload buffers. Initialised and warm prefix bytes describe that preparation. `retry` is a fallback. A moved payload is handed to the RAM insertion path after a successful destination write. It can still be evicted or refused. Check subsequent hits separately. |

These counts do not measure GPU completion, memory bandwidth, latency or FPS. Keep them off in scored runs.

### Confirm paired copies and queue submissions

The v6 through v31 `submissions` section reports two separate kinds of work. A count records what the CPU did. It cannot prove the GPU finished the work or saved time.

- Under `triangles`, `pairs` and `shared` count position dispatches recorded with that program and the pairing flag set. `refused` is a requested program that fell back during setup. `generic` means a trial shader handled an ineligible mesh on its ordinary branch. `original` is the ordinary control. `inputs` covers all submitted triangle records, including original and fallback paths. `packedPairs` and `groupsAvoided` use each encoded command, accounting for bias, singleton triangles and the group limit. Check inputs separately from packed pairs. These counters cannot reveal vertex reuse, cache hits or bytes transferred.
- Under `boundaries`, `visited` and `rejected` describe the search. `skipped` counts only bypassed rejections within the first four positions that the control would inspect. `restricted` counts a search stopped at that limit with unused attempts and further boundaries because of tracked restrictions. `shortTail` records an insufficient suffix. `veto` counts readback vetoes of the new searches. `checked` records comparisons that retained the control, and `report` records the existing report mode. The control and report arms can still do CPU work.
- `extraPlanned` counts proposed additional boundaries before the final readback decision. `extraSent` requires actual sends on both sides of an additional boundary, with adjacent group numbers and rising fence values. `ordinarySent` counts all other such transitions, including controls. A missing group gives no evidence for its transitions. The report mode sends the batch together. `waits` counts calls to the later-group wait hook. These are queue signals, with no observation of fence completion or GPU overlap.

Reject any comparison failure, ordering violation, dependency warning or unmatched report. A warning after the last sample still invalidates a run. Counters can straddle samples. Do not infer missing events from subtraction across independently read fields.

### Confirm the paths each command uses

The v5 through v31 `routes` section includes counts for the following experiments. Each is active only with its own prerequisites. Reads of separate fields can straddle a checkpoint.

| Path | Interpretation |
| --- | --- |
| Instance dispatch | Each recorded conversion contributes to one of the ten routes. `two`, `three` and `wide` need at least three entries. `pivot` and `pivotPair` require an encoded key in the actual root words. `encodedInputs` counts instance descriptors in those commands, including possible null addresses. It cannot tell how many addresses the shader looked up. |
| Instance fallback | `empty` includes a missing table or zero inputs. `original` covers the ordinary shader without a requested variant. `refused` means a variant was requested but the ordinary shader was installed. `noKey` and `short` indicate a variant that took the ordinary search. |
| Live resource table | `walks` counts completed resource walks with the two local slots enabled. `first` and `second` count slot hits. `map` counts requests that went through the backing map, excluding the two seed inserts. `paused` is a subset of `map`, and `resumed` is a subset of `paused`. The first two distinct resources can be retained without a hit or map probe. Diagnostics keeps CPU arrays for inspection. It cannot verify array recycling. |
| Reusable buffers | `shortened` and `ordinary` count newly published heaps under the sizing trial. `omittedBytes` is cumulative nominal capacity omitted at creation. Later growth can cancel any benefit. `direct` and `moved` count validated return hints and repaired positions. `scanned` counts full search fallbacks in a return trial. |
| Write ranges | `input` and `output` count write declarations and resulting union spans independently. `linear` counts batches of at least two declarations handled without the general sort, including bounded insertion. `sorted` counts batches needing that sort. Check mode increments `reference` instead of either route. Its counts and earlier comparison-worker totals can coexist. |

This only changes the opt-in diagnostic record and its reader. Existing configurations, shader packages, translated programs and disk caches stay compatible.

### Identify work on CPU snapshots and heap uploads

Starting in v4, the five additional groups in `work`, `observed` and `fallback` have separate evidence. The reader rejects a reported comparison mismatch, including one logged between samples or after the last sample. Check the process exit status even with a complete log. A zero mismatch total alone does not establish correctness.

| Path | Interpretation |
| --- | --- |
| Heap scatter | `HEAP_CONTROL` counts ordinary pages. `HEAP_DECLINED` counts failed helper creation attempts. The trial records `HEAP_PAGES` and `HEAP_GROUPS`. Each page contributes its own difference from one group per entry to `HEAP_SAVED`. `HEAP_INDEXED`, `HEAP_SPLIT` and `HEAP_BANDS` count pages that used an index, both runs or packed boundaries. A uniform page can have none of the three. Dispatch recording does not prove GPU completion. |
| Snapshot gaps | `SNAP_LOCAL` and `SNAP_SPILL` separate inline plans from lists that needed external storage. A spill still uses the alternative planner. |
| Returns | `RETURN_BORROW` and `RETURN_REBUILD` count groups, including a required rebuild for multiple flights. At the range level `RETURN_VIEW`, `RETURN_JOIN` and `RETURN_SPILL` count nonempty inputs that borrowed, used inline storage or needed external storage. |
| Comparison workers | `SCAN_SMALL` and `SCAN_PARTS` count pieces of work in a single job and in the worker result table, respectively. `SCAN_OWNERS` counts owners examined for overlap. `SCAN_WAITS` counts decisions to call the relay wait. The relay may finish before the wait starts. Neither is evidence of worker speed. `SCAN_MISMATCH` includes the comparison of per-mirror wait ranges in `check` mode. Reject even one mismatch. |
| CPU merges | `MERGE_LAZY` counts requests that initially deferred a page. `MERGE_ALLOC` counts temporary pages subsequently allocated. `MERGE_ACCEPT` and `MERGE_DECLINE` count accepted and over-budget page spans. Refusal returns to the settle path. `MERGE_STREAM_BYTES` counts input bytes considered for streaming. These totals exclude comparison-only runs. |

The `transfers` section keeps the recorded and avoided groups, encoding counts, wait attempts, deferred requests, temporary page bytes, refusals and streamed bytes separate. Counts can move across sample boundaries. Never subtract two independent readings to claim saved bytes. The totals describe CPU allocation traffic and work recorded on a command list. They cannot establish VRAM peaks, shader occupancy or FPS.

### Distinguish scratch demand from actual allocation

Versions 3 through 6 have a `recording` section. Keep the rendering groups separate. Ordinary list activity alone does not show that any RT trial ran. Supply the same diagnostic settings to the unmodified comparison and each experiment. A pool request or an argument reservation alone is an observation. Replayed hints count as activity. Hint refusals, untracked overflow work and oversized CPU bypasses count as fallback, even when other commands succeeded.

| Section | How to read it |
| --- | --- |
| `scratch` | All recording lists. A small chunk is 256 KiB and a full chunk is 4 MiB. New and spare counts refer to successful acquisitions. Failures have their own counters. The byte totals are cumulative traffic through the pool. Independent large allocations and the peak number of simultaneous buffers are outside this total. |
| `arguments` | Actual argument bytes granted in an earlier chunk, the active chunk or the separate growth comparison. A reservation in growth mode can fit existing space. It does not necessarily allocate a chunk. The reservation and the final command can straddle a sample. |
| `overflow` | The decoder's second walk. Recorded slot uses and skipped reads or writes count as covered operations. Ordinary operations count replay beyond the bounded sequence. A failed hint reservation leaves the compact calculation active without these hints. Use the full-key hit counts to check whether an output was reused. |
| `cpu` | Empty CPU vectors with sufficient capacity, empty or short spares requiring reservation, and oversized requests sent directly to ordinary storage. Covered request bytes sum element sizes for requests that fit. They do not measure saved memory. |

Check new full chunks separately from reused full chunks. When new allocations fall and requests rise, inspect pool residency, actual local and shared memory peaks and allocation time on the same driver. Check input and output parity before using timing. Do not estimate a frame rate or 8 GB compatibility from these counters.

### Interpret split calls

The [split command experiment](frame-experiments.md#group-split-dispatches) writes one route and size per issued batch. A prepared record that fails to bind contributes no issued work. In v2 through v31 the `split` section counts explicit `ExecuteIndirect` and root writes. It excludes the writer, signature setup, words per write, state changes and work inside the driver.

| Active parts | Ordinary calls | Grouped calls | Late fallback calls |
| --- | --- | --- | --- |
| 2 | 5 | 2 | 5 |
| 3 | 7 | 2 | 7 |
| 4 | 9 | 2 | 9 |
| 5 | 11 | 4 | 11 |
| 6 | 13 | 4 | 15 |

A negative `callsAvoided` means extra recorded calls. Check six-part late fallbacks before investigating the shader. A positive result still needs matched timing and visual checks. For the [single-record clamp](frame-experiments.md#single-record-indirect-arguments) inspect both scalar counts. For [RT prebuild](frame-experiments.md#defer-ray-tracing-descriptor-copies) use the additional debug totals to distinguish sites, misses, validation and device refusals.

## Plan and check a combined comparison

From a clean environment on an isolated test machine, print the comparisons below. The commands only describe settings or read an existing private diagnostic. They do not apply settings, run the game or publish a result.

```powershell
node scripts/trial-report.mjs --plan
node scripts/trial-report.mjs --plan combined
node scripts/trial-report.mjs --plan scatter-combined
node scripts/trial-report.mjs --plan complete-control
node scripts/trial-report.mjs --plan complete-combined
node scripts/trial-report.mjs --plan complete-combined/LARP_SNAPSHOT_SCATTER/mixed
node scripts/trial-report.mjs --plan complete-combined/LARP_THIN_LARGEST_FIRST/combined
node scripts/trial-report.mjs --plan complete-combined/LARP_PSO_BIND_HANDOFF/0
node scripts/trial-report.mjs --plan direct-scatter-combined
node scripts/trial-report.mjs --plan direct-scatter-combined/LARP_SNAPSHOT_SCATTER/trimmed
node scripts/trial-report.mjs --plan direct-scatter-combined/LARP_BARRIER_SEARCH/texture
node scripts/trial-report.mjs --plan direct-combined/LARP_DIRECT_SLAB_FIT/index
node scripts/trial-report.mjs --plan scatter-combined/LARP_HEAP_SCATTER_GROUP/omit
node scripts/trial-report.mjs --plan combined/LARP_RT_TRIANGLE_COPIES/tiles
node scripts/trial-report.mjs --coverage combined/LARP_RT_TRIANGLE_COPIES/tiles play.log
```

Each plan gives a matched reference and separate `timing` and `diagnostics` fields. Use the indicated features, set only the listed trial values and remove the listed overrides. Preserve the same native render path and visual settings in both runs. Use the comparison protocol below for every run. The plan does not inspect other environment variables or the launcher.

To isolate heap grouping, compare `scatter-combined` against `scatter-combined/LARP_HEAP_SCATTER_GROUP/omit`. Both use heap scatter. This holds the other 30 choices fixed. For a one-factor repair, append the exact switch and one listed choice to the original combined name. To test the scan, use `LARP_SNAPSHOT_SCAN/fenced`. Omitting the scan would disable merging too, so the reader rejects that comparison. The first command lists the choices. Observation, check and disk-store modes need their own comparisons. Keep optional size bins separate. The complete pair also includes queue searches, promoted constants and first-use handoff. Keep training and tracing disabled in these comparisons.

`--coverage` expects the requested comparison name and a v31 gameplay log. It shows cumulative activity by family and activity since the first sample when available. A family can include multiple code paths. In `programs`, check the specific triangle copy, packed read, instance search and position read programs, the direct slab allocator, barrier search mode, snapshot schedule and first-use locks, especially `other` and `seen`. Linear copies are shared by two shaders and cannot identify which program handled indexed data. Review `buildWork` for the individual CPU shortcuts. The array reuse portion of the instance-table experiment is inactive in diagnostics. Investigate work outside the plan, fallback, unused modes and missing coverage before timing. These observations do not establish the environment, correct rendering, GPU completion or FPS.

## Combined hardware comparison

Compare [returning a reusable buffer](buffer-experiments.md#returning-a-reusable-buffer) with the same slab placement and size policies throughout. Check the separate interval report and measure release and sweep costs together.

For [heap upload groups](frame-experiments.md#grouping-small-graphics-heap-uploads), first run the default copy queue. Next keep `LARP_HEAP_SCATTER=1` in both the matched scatter control and the combined comparison. Vary only the group switch for its own comparison. Record when the queue or ordinary shader handles the work instead.

Compare [CPU and GPU merge work](frame-experiments.md#merging-cpu-and-gpu-changes) with the same protected scan setting on both arms. Use the separate merge check before timing.

Include the [CPU comparison workers](frame-experiments.md#collecting-cpu-comparisons-in-scan-order) in the snapshot check. Keep worker counts fixed and compare output before timing.

Check the [return paths](frame-experiments.md#returning-gpu-writes-to-cpu-memory) with `check` alongside the CPU snapshot check, then compare each separately and together.

Run a separate [CPU snapshot comparison](frame-experiments.md#planning-cpu-snapshots-before-gpu-writes) with `check` before testing `bounds`. Reject any mismatch or copy-back race.

Check [live table CPU work](frame-experiments.md#building-live-instance-tables-on-the-cpu) together with the GPU lookup and with each part disabled in turn. Diagnostics keeps CPU copies. Measure vector reuse with diagnostics off.

Compare the [ray tracing instance lookup](frame-experiments.md#searching-the-ray-tracing-instance-table) with the same settled table generation rules and input patch mode. Examine shader timings and memory traffic separately. Check for missed geometry and incorrect visibility on both GPU vendors.

Check [texture choices](frame-experiments.md#checking-texture-choices) in matched Play diagnostics. Require a final `end` with `textureGuard` equal to `unchanged` and coverage in both arms before a full-detail comparison. Mark any missing, rejected or simulated result inconclusive. Keep image, motion and timing reviews separate.

Verify [submission boundaries](frame-experiments.md#finding-safe-submission-boundaries) in a separate diagnostic run before any timing comparison. Reject order violations, unmatched lists, missed dependencies or a comparison mismatch. Compare planning time and actual overlap with the same queue depth gate and group count.

Compare [translator queue lookup and ranking](frame-experiments.md#finding-pending-work-on-the-cpu) with the same worker limits and other trial settings. Keep list submission order and worker admission unchanged. Confirm the diagnostic counts before testing with diagnostics off.

Check the [fed snapshot shader](frame-experiments.md#fed-snapshot-shader) on its ordinary path first. Compare [compact tables](frame-experiments.md#compact-snapshot-tables) with mixed. Hold the full group fixed and compare mixed with trimmed to isolate [exact payload repairs](frame-experiments.md#mixed-snapshot-repairs). Compare each of the other four schedules with the same parent. Verify ordinary dispatch, repaired batches and fallback separately.

Keep slot reuse enabled for [reuse of equal-sized buffers](buffer-experiments.md#reuse-of-equal-sized-buffers). Add the short, long and tight sizing trials separately to the same complete group. Check the 4 MiB budget class and sustained identical widths before scoring tight. Compare the previous bump-only bins with reuse disabled in a separate pair. Confirm that shortened heaps were published before attributing any memory change to sizing.

For the [command-list close queue](frame-experiments.md#command-list-close-queue) compare ordinary recording, deferred inline, original asynchronous and the repaired schedules with all other factors held fixed. Confirm a nonzero number of actual asynchronous closes before attributing a result to worker scheduling. Keep both existing switches unset in the initial group.

Repeat the same group with the [promoted constant experiment](frame-experiments.md#promoted-constant-fills). Use the complete pair and compare the local, checked and repeat baselines with [their respective address windows](frame-experiments.md#reuse-exact-address-windows). Add the [bounded index](frame-experiments.md#index-long-irregular-lists) to each window arm separately. Include the original enabled mode as a separate control. Reject any reported mismatch even after the last complete sample. The original cross-epoch trial regressed in the streaming screen. None of these variants changes a release default.

Build one private `compiler-trials` binary without `continuation` and record its digest. Use exactly this binary for both arms with isolated saves and settings. Start each arm in a fresh process on the same adapter. For both arms use hardware RT, all original shadows and graphics, native 3440 × 1440, no mods, no upscaling and no frame generation. Verify the internal render resolution and output mode. Use `LARP_RT=hardware` and `LARP_NO_MODS=1` in both arms. Leave joint, packing, tracing, counter collection and observation switches unset.

The table defines five starting comparisons. For `control` and `combined`, leave heap scatter off and its grouping switch unset. For `scatter-control` and `scatter-combined`, set `LARP_HEAP_SCATTER=1` in both arms. These groups leave `LARP_FED_DIRECT` unset and request 30 and 31 switches respectively. The corresponding comparisons with the `direct-` prefix set `LARP_FED_DIRECT=1` in both arms and add one placement switch in the combined arm. The `direct-scatter-combined` group requests the first 32 choices. Check device support and do not override an alias opt-out. Start these four controls with all table switches unset. Their combined arms start with `mixed` for snapshot scatter to match earlier runs. The complete pair below starts with `chunks`.

For all 45 choices use `complete-control` and `complete-combined`. Both include direct placement and heap scatter, keep the first-use lock and smallest-job selection enabled, and remove tracing, prebinding and the older upload search trial. Use `0` for [first-use handoff](frame-experiments.md#first-use-of-unrelated-pipelines) in this control. Its presence affects the prepared identity even though the values share an identity. Always compare within a pair. For the scheduling change compare `reuse` with `combined`. Check `queueWork`, `constantWork` and `earlyUnlock` before crediting an effect. Retain the winning combination only after the complete comparison with its matched control. Never disable the first-use lock.

| Switch | Combined value | Compare if this factor regresses |
| --- | --- | --- |
| `LARP_COPY_SLAB_RETURN` | `tracked` | `hint`, `cached` with reusable buffers |
| `LARP_COPY_SLAB_SEARCH` | `bound` | `rank`, then separate `rescue` and `join` memory trials |
| `LARP_COPY_SLAB_BATCH` | `native` | Check actual device support and eligible groups separately |
| `LARP_BARRIER_SEARCH` | `combined` | `texture`, `snapshot` |
| `LARP_SNAPSHOT_SCATTER` | `chunks` | `mixed`, `trimmed`, `balanced`, `quad`, `pair`, `vector` |
| `LARP_DIRECT_SLAB_FIT` | `compact` | `index`, `join`, `hint`, `small` in direct comparisons |
| `LARP_TIGHT_HASH_BUFFERS` | `1` | Check driver support and padding with `observe` separately |
| `LARP_PIPELINE_BLOB_READ` | `borrow` | Compare `reuse`, `striped` and `combined` separately on cold and warm loads |
| `LARP_SPLIT_COMMANDS` | `combined` | `short`, `prefix` and separate `observe` coverage |
| `LARP_CLAMP_SINGLE` | `all` | `split`, `guarded` and separate `observe` coverage |
| `LARP_RT_DECODE_REUSE` | `compact` | `indexed`, `guided`, `pooled`, `spill`, `adaptive`, `direct` |
| `LARP_RT_DECODE_DISPATCH` | `both` | `indices`, `positions`, `dense`, `tail`, `slack`, `reuse`, `guarded`, `grow` |
| `LARP_RT_PREBUILD_MEMO` | `combined` | `defer`, `pooled`, existing `1` and uncached sizes with the switch unset |
| `LARP_HEAP_SCATTER_GROUP` | `mixed` | `vector`, `uniform`, `bucket`, `split`, `fill`, `bands` with scatter on |
| `LARP_SNAPSHOT_MERGE` | `combined` | `lazy`, `bounded`, `stream` and separate `check` with protected scans |
| `LARP_SNAPSHOT_SCAN` | `slots` | `fenced` control and separate `check` |
| `LARP_SEND_AS_PREPARED_SEARCH` | `skip` | Compare `linear`, `regions`, `guarded` and `regions_guarded`. Use `check` or `regions_check` in diagnostics. |
| `LARP_SNAPSHOT_RETURN` | `combined` | `borrow`, `join`, `stream` and separate `check` |
| `LARP_SNAPSHOT_RANGES` | `bounds` | `inline` and separate `check` |
| `LARP_RT_INSTANCE_TABLE` | `guarded` | `adaptive`, `combined`, `recent`, `arrays` |
| `LARP_RT_INSTANCE_SEARCH` | `three` | `two`, `wide`, `pivot`, `pivot_pair` |
| `LARP_RT_INPUT_WRITES` | `span` | `changed`, `word` |
| `LARP_RT_TRIANGLE_COPIES` | `pairs` | `shared`, `quads`, `tiles` |
| `LARP_RT_PACKED_READS` | `blocks` | `words` |
| `LARP_RT_POSITION_READS` | `adjacent` | `striped` |
| `LARP_RT_BUILD_ORDER` | `combined` | `inline`, `runs`, `borrow`, `scratch` and diagnostics-only `check` |
| `LARP_CARD_REFRESH_SEARCH` | `owner` | `resume` and diagnostics-only `check` |
| `LARP_ROOT_CONSTANT_SCAN` | `both` | `index`, `groups` |
| `LARP_PSO_HOLD_REUSE` | `fused` | `combined`, `paired`, `roots`, `repeat`, `eager` |
| `LARP_INFLATE_REUSE` | `workers` | `workers64`, `both`, `entries`, `spares`, `scratch`, `combined` and [optional disk hits](frame-experiments.md#moving-a-verified-store-payload-into-ram) with `records`, `records_large` or `combined_records` |
| `LARP_RESIDENCY_TRACKING` | `combined` | `drain`, `split`, `timeline`, `probe` |
| `LARP_DETILE_GROUP` | `combined` | `format`, `tile`, `words`, ordinary and grouped copies |
| `LARP_THIN_LARGEST_FIRST` | `reuse` | `combined`, `lookup`, `rank` |
| `LARP_CBV_SCRATCH_REUSE` | `index` | `index_local`, `index_repeat`, `window`, `window_local`, `window_repeat`, `checked`, `local`, `repeat`, `1` |
| `LARP_PSO_BIND_HANDOFF` | `spread` | `wide`, `1`, `0` |
| `LARP_RT_TRANSIENT_POOL` | `combined` | `locks`, `sample`, `empty`, `borrow` |
| `LARP_BUFFER_HEAP_SEARCH` | `combined` | `search`, `bounds`, `prefix`, `refill` |
| `LARP_INFLATE_PEERS` | `recover` | `ready`, `fresh`, `standard` |
| `LARP_ROOT_LOOKUP` | `combined` | `scratch`, `probe` |
| `LARP_TEXTURE_INFO_REUSE` | `combined` | `local`, `rolling` |
| `LARP_TEXTURE_BUDGET_READS` | `masked` | `combined`, `exact`, `audit`, `totals`, `pages` |
| `LARP_COMPACT_LOOKUP` | `combined` | `buckets`, `recent` |
| `LARP_MIP_FOOTPRINTS` | `combined` | `exact`, `layers` |
| `LARP_MIP_RECORDS` | `combined` | `compact`, `reuse`, `scan`, `bands` |
| `LARP_UPLOAD_HOLDS` | `staged` | `combined`, `busy`, `refs`, `small`, `move`, `widths` |

1. Confirm the trial build and actual paths in a separate diagnostic run. Distinguish an exercised feature, a supported but unused path, an unsupported fallback and missing evidence. A selected switch alone cannot show which path ran.
2. Follow the [performance protocol](performance.md). Match scene, save, camera route, driver, display, thermal conditions and cache state. Check preparation separately. Use one normal warm-up, then compare control against itself before alternating control and combined runs. Retain at least three valid runs per arm. Repeat a separate warm restart.
3. Keep scored runs free of tracing and captures. Record average base FPS, 1% lows, frame-time p50, p95, p99 and maximum, missed 16.67 ms budgets, hitch counts, local and shared memory peaks, and run-to-run spread. Do not pool different adapters, display modes or resolutions. Use [PresentMon](frame-experiments.md#inspect-slow-frames-with-intel-presentmon) only for separate diagnosis.
4. Review matched reference, control and candidate images plus separate motion clips. Inspect textures, shadows, lighting, reflections, geometry and motion. Test NVIDIA RTX and AMD RX 6000 or later, including an 8 GB device. If necessary, test reduced resolution on the constrained device as a separate comparison with unchanged quality settings.
5. If any result regresses, remove one factor at a time from the same complete group to locate interactions. Test the implicated alternatives with the remaining factors fixed. Repair the cause, repeat the focused test and the combined comparison, and keep the failed runs. Require credible speed and visual evidence before proposing a default change.

Check [packed index reads](frame-experiments.md#packed-index-reads) and [card refresh searches](frame-experiments.md#finding-writers-during-a-card-refresh) individually and with the same group. Reject a card refresh mismatch even after the last sample.

Version 15 adds `chunkTables`. For batches recorded with compact tables, compare the recorded entry and group counts with the wide schedule for the same slots. The byte figures cover logical table entries only. They exclude alignment and resident memory. The individual counters can straddle a report. A fallback to a wide mixed repair can report both `SS_MIXED` and `SS_FALLBACK`. Only `SS_CHUNKS` confirms a compact dispatch.

Version 14 adds three reports for the complete pair.

- `queue` counts orderings, rank tables, queue indexes and first-pass stops that skipped at least one sample. `weights` counts first-pass weights skipped. `front` and `back` count retries shortened by one known miss. The original retry might already have finished before its last entry.
- `constants` separates local, checked and repeat searches. A checked window alone cannot prove that a sorted group or recent hint was used. Check `index` and `recent` for that. `reused` counts successful cross-epoch revalidation in the new policies. `legacy` counts successful revalidation of the original title-backed fills. Any window mismatch rejects the log.
- `lockTurns` counts returns from the original, handoff, wide and spread locks. A cancelled prebind can finish a turn without a driver call. These counts show which lock policy ran. Only a separate bind trace can establish that a call reached the driver. `release` counts actual unlocks after a waiter observed completion on its exact object. Do not infer a saved wait from a lock policy count.

Version 13 adds [`snapshotScatter`](frame-experiments.md#mixed-snapshot-repairs). Each mode counts recorded batches. `mixed` requires a real repair. `clean` counts ordinary aligned batches using that schedule. `original` counts batches using the original shader. `fallback` counts requested batches that could not use the selected shader. `runs` and `slots` cover all shader batches. `copies` and `bytes` cover just the repaired payloads. A clean hit alone cannot verify the repair path.

Version 12 adds [`barrierSearch`](frame-experiments.md#searching-pending-barriers). A checked decision contributes to one selected mode. Check texture and source activity independently in a combined run. `prefix` counts prior texture records already checked for ordering boundaries. `table` and `single` count indexed texture decisions and their single-resource subset. `source` counts indexed source decisions. `fallback` reports capacity limits or allocation failures. Any nonzero `mismatch` invalidates the entire diagnostic.

Version 11 adds [`directSlabs`](buffer-experiments.md#reusing-cpu-visible-video-memory). The mode fields and `original` count placements in existing slabs. `joined` counts allocations across the two regions and `cached` counts validated address hits. `new` counts slabs installed in the pool. `failed` counts requests that could not obtain a slice. `disabled` counts eligible requests when the pool is disabled or unsupported. Check device support and the active program before interpreting any comparison.

Version 10 adds [`positionReads`](frame-experiments.md#quantised-position-reads). Read `original`, `refused`, `adjacent` and `striped` as nonempty recorded position calls. `inputs` counts vertices on misses, `reused` counts requests that avoided dispatch, `pairs` counts lanes assigned two vertices and `wide` counts pairs assigned one four-word vertex load. These are command and input counts. They cannot establish physical memory traffic.

Version 9 adds `triangleBlocks`. Under the new modes `quads` and `tiles` count dispatches using the four-vertex paths. `linear` counts tightly packed nonindexed streams in either mode. `blocks` counts sets of four vertices on the block paths and `edges` covers their individual leading and trailing vertices. The older `groupsAvoided` total also includes the new modes from version 9. These decisions describe recorded commands only. See [aligned vertex copies](frame-experiments.md#aligned-vertex-copies).

Check [triangle copy work](frame-experiments.md#paired-triangle-copies) separately. Selecting the shader alone does not establish that a paired dispatch ran.

The listed development switches affect runtime behavior only. Keep the same prepared programs and driver for warm comparisons. A separate executable can change startup identity. Never reuse evidence from a different build as if it tested this one.

## Comparing RT pool work

Use `complete-control` and `complete-combined` first. Repeat the latter with `/LARP_RT_TRANSIENT_POOL/omit` to restore ordinary pooling. The [RT pool trials](frame-experiments.md#ray-tracing-transient-buffers) also have separate controls for shared sampling, pressure drains and spare loans. Keep the same resolution, graphics settings, hardware ray tracing, shadows and cache identity. Keep upscaling, frame generation, mods, budget simulation and manual texture reductions off.

From v16, `transients` reports reused and shared samples, skipped and real pressure drains, ordinary hits, eligible attempts, oversized loans and excess returns. `missBytes` counts rounded requests on a pool miss before resource creation. `reserved` counts temporary slots after overlap and `yielded` counts returns that would otherwise have fit. `extraBytes` sums spare capacity above those rounded requests on loans. Neither measures live VRAM. Compare actual driver memory, allocation failures, creation times and high-water marks. In `--coverage`, `transientWork` distinguishes loans from eligibility and reused samples from skipped drains. There may be no opportunity for any of these paths in a short run.

A v16 or newer Play report also includes `textureDetail`. `coarser` excludes the entire process, including a reduction before the first report. `ineligible` covers a missing hook, manual reduction or supplied budget. `coverage` means there is insufficient sampling or movement in the choice counter. Even `no-reduction-observed` only covers the period reported. Check the [final native texture guard](frame-experiments.md#checking-texture-choices) separately on both arms, including after the final diagnostic sample. A missing or rejected guard, changed rendering, or unexplained tail or memory regression disqualifies a result.

## Checking buffer heap work

Run the complete comparison before changing a single factor. Compare `complete-combined/LARP_BUFFER_HEAP_SEARCH/omit`, then isolate `search` and `refill`. Keep the unmodified control, graphics settings, workload and cache state matched. The diagnostics build compares each accelerated fit to an ordered scan of the same map under the same lock. It also checks the remaining refill demand against the original walk. It uses the original result on disagreement. A nonzero `BH_MISMATCH` rejects the log.

The v17 and later `bufferHeaps` section separates skips by size, prefix seeks, visited runs, original scan visits, refill counter reads and original refill visits. `heapWork` in coverage reports the three paths separately. A seek may still begin at the first remaining node. These counters omit tree traversal overhead and the cost of maintaining the bounds. No count measures time saved.

Exercise small uploads, alternating allocation sizes, both-sided joins, growth failures, an idle heap release and reuse of the same slot. Compare placement failures, committed fallbacks, memory peaks, allocator lock time, CPU frame time and GPU frame time. Check the texture guard, matched frames and motion separately. Repeat on both physical memory classes and verify a separate warm restart.

## Checking concurrent decompression

Use the matched complete pair first. To isolate allocation recovery, compare `complete-combined` with `complete-combined/LARP_INFLATE_PEERS/ready`. Compare the latter with `/LARP_INFLATE_PEERS/standard` and `/LARP_INFLATE_PEERS/fresh` to isolate successful allocations. The complete control uses `standard`. An omitted switch in an ordinary experimental build does not request the early probes. Keep the RAM budget, disk cache, worker count and file contents identical. Keep verification and split record promotion out of this comparison.

In v31, `releaseSteps` counts eligible groups, groups with at least one completed refund, the number of such steps, cumulative bytes returned early, groups that stopped doing so under pressure and mismatches. A mismatch invalidates the log. `releaseWork` separates observations and pressure from actual steps. Compare the [release queue](frame-experiments.md#returning-space-to-the-release-queue) in `complete-combined` against `complete-combined/LARP_UPLOAD_HOLDS/combined` and the `busy` variant. Count the change in bytes awaiting cleanup separately from any reduction in caller-side releases.

In v29 and later, `pipelineRecords` distinguishes joint lookups (`paired`), two new bits (`fresh`), one new bit (`upgraded`), root-only lookups (`roots`) and direct ownership (`direct`). A nonzero `mismatch` rejects the log. Only `PH_FRESH` counts joint lookups where the control needed two insertions. These are CPU observations. Every switch still reaches the driver. Compare `complete-combined` with `complete-combined/LARP_PSO_HOLD_REUSE/combined`. The earlier combined groups still use `combined`.

In v28 and later, `spareTransfers` separates exact transfers (`taken`, `bytes`) from hints (`posts`), attempts to reach a donor (`checked`), busy locks (`busy`) and oversized local searches skipped (`oversized`). Only `loanWork.transferred` proves a transfer. One buffer can move repeatedly. Summing the transferred capacity cannot establish lower memory use. Compare `complete-combined` with `complete-combined/LARP_INFLATE_REUSE/both` and `complete-combined/LARP_INFLATE_REUSE/workers64`. The four older combined groups still use `both`.

In v27 and later, `decodeRecovery` reports delayed probes, candidates found after pressure fell, failed allocation probes, retained candidates and successful writes of retained data. Only the last count establishes completed recovery. It is a subset of late completions. Never add the two totals. Check `decodeRecoveryWork` and the full counters separately. A pressure change can occur between any two observations. Keep allocation failures confined to the isolated test fixture.

In v18 and later, `peers` reports watched misses, the two earlier lookup hits, post-reservation probes by storage source, busy shards, late candidates, successful writes and the number of verified prefix bytes written. A failed late write rejects the report. The coverage field `peerWork` distinguishes a candidate from a completed write. Counts across a sample boundary are independent. A late hit cannot save the read that already finished.

Use an ordinary route and a route with repeated texture requests. Compare decompression time, worker occupancy, archive reads, file errors, host memory and long frame times. Reject changes to texture detail, image stability or motion. The test suite lists the forced overlap, contention and pressure cases separately. Verify both memory classes and keep scores separate from all diagnostic instrumentation.

### Reading root layout activity

In v19 and later, `layouts` separates nonempty query arrays from parameter and sampler buffers that fit a local spare. Each nonempty `repacked` array needs a fresh, right-sized buffer before a new layout can enter the shared cache. At the end of a quiet interval, compare nonempty arrays minus both reuse counts plus repacks. This measures requests for vector storage only. Ignore differences smaller than the change in total queries.

`quiet` means that no publication was seen in the relevant group. A changed group invites a nonblocking probe. A busy lock falls back to creation. Only `matched` means a complete layout on the same device became available and a driver creation was avoided. `creates` counts attempts including failures. The diagnostic counts can straddle jobs. Check the warm-up and in-play deltas separately. Compare `complete-combined/LARP_ROOT_LOOKUP/omit`, `scratch` and `probe` against the full group. The [root signature experiment](frame-experiments.md#preparing-root-signatures) leaves first-use protection intact.

### Reading the texture allocation counters

In v20 and later, `textureInfo` reports texture allocation queries, answers from the worker and shared caches, driver calls, invalid driver results, full cache clears, new entries, individual replacements, duplicate insertions and bypasses. An invalid answer can occur while probing the optional small alignment. The original fallback to the ordinary alignment stays in place. Compare the rate per query and any placement errors with the control.

Check `complete-combined` against `complete-control` first. Use `complete-combined/LARP_TEXTURE_INFO_REUSE/omit`, `local` and `rolling` to diagnose interactions. Keep the original allocation cache enabled. Without full clears in control or individual replacements in the candidate, the run only covers the worker cache or the initial fill. A bypass can mean the requested storage was unavailable. Count a replacement only after successful insertion. Do not infer VRAM savings, frame time or visual equivalence from these CPU counts. See [texture allocation lookups](frame-experiments.md#texture-allocation-lookups).

### Reading the texture budget checks

The v21 and later `budgetReads` counts cover VODKA's allocator byte queries and the internal page search. `totalsFast` counts the probes that returned local allocation and block totals directly. `pagesFast` counts avoided free-space calculations. Full counts cover all other calls through these two sites. Due counts are the subset of full calls on an eligible trial path that already needed an allocator budget refresh. They do not indicate whether the refresh succeeded. Samples can straddle updates.

For the [texture search](frame-experiments.md#skipping-impossible-texture-placements), first check `complete-combined/LARP_TEXTURE_BUDGET_READS/audit` with diagnostics. In v30 and later, `textureSearch` gives eligible requests, visits to existing blocks, actual skips and audited predictions. A nonzero mismatch rejects the log. `textureSearchWork` separates these paths from the older budget shortcuts. Only a positive `skipped` indicates work avoided in this search.

Compare `complete-control` with `complete-combined` and use the `combined` alternative to isolate the new mask. Try `exact`, `omit`, `totals` or `pages` to examine each contribution. The [texture budget trial](frame-experiments.md#texture-budget-queries) should show activity only in its chosen paths. Require equal workload and texture quality, no allocation regression, stable memory metrics and paired visual and timing evidence.

### Checking texture compaction lookups

In v22 and later, `compactLookup.indexed` counts bucket lookups, including misses. `repeated` counts answers reused for consecutive equal heap IDs. `linear` includes short snapshots and the unchanged control. `checked` counts accelerated answers compared with the original. The reader rejects any nonzero `mismatch`.

Compare `probes` with `original` for the number of heap IDs visited in the search and the equivalent ordered scan. Neither counts construction, hashing, checks of the previous ID, or diagnostic verification. Totals can straddle a sample. The counts cannot predict time saved or bytes freed. Require a pressured scene with indexed or repeated lookups between samples before drawing conclusions. Keep compaction mode, pressure inputs and texture quality fixed.

### Guarding shader cache inputs

The compatibility test checks source identity in addition to the exact unit test selections. The v0.7.2 root and pipeline pins still apply. Only the exact two-line, compiler-only local binding immediately before the existing root call is excluded from the release source comparison. A missing, duplicated or moved binding fails that check. A separate test compares the trial mappings, serialized descriptor, error path and bytes consumed by the device with the ordinary implementation. The WARP check compares 1024 keys across four modes and requires five lookups through the original function to find the same stored objects.

The separate staged-package test still needs the built replacements and release DXC. A passing source check cannot establish driver acceptance, package identity, preparation time or warm restart behavior.

### Checking mip footprints

In v23 and later, `mipFootprints.exact` counts worker cache hits. `layers` counts same-level layout reuse across array slices in one batch. `uploads` and `readbacks` split those hits by caller. `misses` counts eligible requests sent directly to the device. `bypass` includes disabled controls and excluded formats. A separate call verifies each hit in a diagnostic build. `checked` counts those verification calls. Reject any sample with a positive `mismatch`. Counts are cumulative and can straddle a report.

Compare the complete group first, then omit `LARP_MIP_FOOTPRINTS`, and compare `exact` with `layers` if actual gameplay used both. Establish hits after the first sample. A reduction in requests does not measure GPU time or video memory saved. Use diagnostics only for correctness and activity. Keep them out of scored comparisons.

### Interpreting CPU readback records

In v26 and later, `uploadHolds` reports source copies avoided, paired output copies avoided, event transfers and local width queries avoided. First owners and inline probes count as observations. Each skipped output also avoids one temporary scratch reference. These counts say nothing about allocation size or GPU completion. A mismatch invalidates the log. See [upload references](frame-experiments.md#keeping-a-single-reference-per-upload-buffer).

In v25 and later, `detileWrites` records identical writes skipped, partial writes, full writes and 32-bit words saved by the command trial. A mismatch invalidates the log. Check `detileWork.skipped` and `partial` separately from `tiled`. Only a change of group shape can reach the tiled path. Earlier comparisons keep the original `format` selection.

In v24 and later, `mipRecords.dense` and `listed` count compacted entries in complete sequences and explicit ID lists. `full` counts ordinary entries. `savedBytes` is the cumulative difference in CPU payload bytes for these records alone. It excludes container headers, allocator overhead, GPU allocations and record lifetimes. It cannot establish a change in peak memory.

`reused` counts nonempty CPU readback plans whose list storage was reused. `advanced` counts searches that skipped a known prefix, and `skipped` totals the entries bypassed. `bands` counts membership tests against validated runs of slices. A positive `mismatch` invalidates the entire log. Inspect both uploads and readbacks across full and partial textures before comparing separate uninstrumented runs.
