# Performance lessons through VODKA 0.9.2

Start with the slow scene and the work it actually completes. Three past results
explain why average FPS alone can send the next change in the wrong direction.
These are the maintainers' historical observations. No gain is assumed for a new build.

| Evidence in the release notes | What to do with it |
| --- | --- |
| **0.5.0 vs 0.4.15**, RTX 3070, 6 cores / 12 threads, Series S, hardware ray tracing. City FPS rose 27.1% at 720p DLSS Ultra Performance and 8.7% at 1080p Quality. The GPU-bound prologue gained 2.4% at 1080p Quality. | Use the reduced-resolution city run to expose CPU limits. Repeat at the intended output and quality before claiming a player benefit. |
| **0.7.2**, first prologue run. FPS rose 8.4%, but the 1% low fell from 32.72 to 28.37 FPS and peak resident RAM rose from 10,317 to 21,973 MiB. Pipelines were outstanding and the visual check dropped an indirect execution. | Discard the speed claim. Compare pipeline readiness and work completed before interpreting the timing. |
| **0.9.1**, RTX 3070. In isolation, FIFO streaming cut late texture detail per kilometre by 22% at 180 km/h while highway FPS fell about 3.5%. The complete release gained 6.2% on that route versus 0.9.0. | Keep both streaming quality and frame times in the result. A release comparison cannot isolate the effect of one scheduler change. |

## What shipped and what changed course

The line ranges cover all 47 release sections in the [0.9.2 changelog](../../CHANGELOG.md),
oldest first. The version numbers identify sections even if later releases move the lines.
Each row describes its own period. Later rows record reversals.

| Releases | Lines | Changes worth preserving or retesting |
| --- | --- | --- |
| 0.1.0, 0.1.1 | 1215–1251 | Batching and reuse cut command lists per frame from 152.5 to 78. Fusing position math broke equal-depth matches on skin. Preserve exact position calculations. Heat haze became optional. |
| 0.2.0, 0.2.1, 0.2.2 | 1183–1214 | The renamed runtime added background pipeline compilation and a Series S upscaler fallback. NVIDIA fixes covered 32-lane shadows, water and a ray-tracing compaction hang. Async compilation needed limits in 0.4.1. |
| 0.3.0, 0.3.1, 0.3.2 | 1114–1182 | Profile-guided optimization, pooled audio scratch and driver working-set trimming shipped. Incomplete mip levels caused black terrain. Keep a complete level visible during upgrades. On 8 GB cards, shrinking the entire streaming pool delayed maps and clothing. Budget categories separately and reuse existing slots at the limit. |
| 0.4.0, 0.4.1 | 1073–1113 | Parallel recording and Ray Reconstruction (RR) arrived. [Synchronous depth-only pipelines](../../crates/larp-gpu/src/pipeline/host.rs#L113) preserved startup shadow casters. Deterministic [sampler placement](../../crates/larp-gpu/src/pipeline/samplers.rs) fixed warm restarts. Removing the game's spatial filters under RR produced red glass, grain and slower reflective scenes. |
| 0.4.2, 0.4.3, 0.4.4, 0.4.5 | 1023–1072 | Window modes, HDR-safe sharpening, a new launcher and HDR10 changed the display path. Turning off ray tracing lost indirect light indoors. Check interiors and highlights when comparing presets. |
| 0.4.6, 0.4.7, 0.4.8, 0.4.9 | 983–1022 | Queued waits retained their fences. Opus and reverb moved off the mixer. Letterboxing addressed aspect ratios. Four replacement mesh shaders were withdrawn after foliage geometry broke. |
| 0.4.10, 0.4.11, 0.4.12, 0.4.13, 0.4.14, 0.4.15 | 935–982 | Update distribution, 4K buffers, stale NVIDIA draw data, ultrawide and CPU scheduling changed. The 0.4.14 package paired the new launcher with a pre-0.4.12 runtime. The corrected package added a build ID check. Verify the executable behind every visible option. |
| 0.5.0, 0.5.1, 0.5.2 | 860–934 | Deferred lists and async compute sped up the city. The hotfix protected audio threads on busy CPUs and restored timer margin. Streamline went from four buffers back to two for pacing. Retain referenced resources during deferred recording. |
| 0.5.3, 0.5.4, 0.5.5 | 766–859 | Memory checks moved [before claiming compile work](../../crates/larp-gpu/src/pipeline/make.rs#L5818) to prevent deadlock. Workers began checking physical and commit headroom independently. A warm pipeline manifest shipped. Optimizing dead shader instructions corrupted operands shared with live code, turning smoke red. |
| 0.6.0, 0.6.1, 0.6.2, 0.6.3 | 679–765 | Spare VRAM could keep Super Resolution (SR) ready for RR transitions. Detiling scratch was capped. Restoring the original shader fixed nightclub fog. Reusing decoded textures reduced aiming stalls. Scaled DLSS regained 16-pixel alignment to fix reflection lines, including 2000×832 internally at 3440×1440 Balanced. |
| 0.7.0, 0.7.1 | 502–678 | Full, Balanced and Fast shader preparation, background saves and experimental Radeon support arrived. Keep saves ordered through commit, preparation settings consistent online and offline, and the prior texture level visible until every slice is ready. |
| 0.7.2, 0.7.3 | 406–501 | Promoted shader bindings, smaller low-RAM pager limits and core-aware scheduling shipped. Older updaters missed companion files. Two sun classifiers reverted to ordinary bindings after 16×16 dark tiles appeared. Test upgrades as well as fresh installs. |
| 0.7.4, 0.7.5, 0.7.6 | 321–405 | A targeted barrier restored rain. Lighting work split across threads, Frame Warp gained an installer and logging moved off submission. [`LARP_THIN_STREAM_YIELD`](../../crates/larp-gpu/src/list/thin.rs) stayed opt-in after yielding under load worsened driving results. |
| 0.7.7 | 282–320 | GPU-specific shader keys, fence-retired slots, persistent zlib storage and shared profiles shipped. Lighting splits became optional after reflection errors. Against 0.7.6, the 8 GB RTX 3070 driving test reported p99 falling from 59.20 to 42.88 ms and ≥100 ms hitches from six to zero, with separate motion checks. |
| 0.8.0, 0.8.1 | 213–281 | VRAM estimates and F9 frame counts improved. Lighting splits returned with isolated state and mirror history. A wave exchange optimization was disabled after reflection ghosting. The launcher fixed proxy crashes and native ultrawide selection. |
| 0.9.0 | 95–212 | Adaptive pacing, high-resolution waits, native triple buffering and bounded SR retention shipped. Lighting consumers had to wait for their producers. Rewriting full zlib caches caused freezes up to six seconds. [Plain zlib writes](../../crates/larp-hle/src/modules/dstorage/store.rs#L457) became opt-in while BCPack caching continued. |
| 0.9.1 | 61–94 | FIFO streaming retained urgent synchronous reads. Low-RAM trimming, target cleanup, audio diagnostics and an optional steadier sound mode shipped. Raw reflections cost 4.9% FPS and 201 MB more alias memory in one RTX 3070 1440p Quality test. Keep that option fixed in timing tests. |
| 0.9.2 | 3–60 | One deadline now spans flip and direct Present. Frame generation paces separately. SR and RR have separate preset choices. Controller routing, mod profiles, GPU readback ordering and build-profile checks changed. No shader translations changed from 0.9.1. The startup pipeline list can still refresh. |

## Next experiments

These are hypotheses using existing controls. Run one change per restart and verify
that the intended path actually ran. Keep graphics settings fixed within each pair.

1. **8 GB GPU, 6 cores / 12 threads, limited RAM.** If late textures and read
   backlogs coincide, compare the default DirectStorage [`worker_pool`](../../crates/larp-hle/src/modules/dstorage.rs)
   with `LARP_DSTORAGE_TOPOLOGY_V2=1`. With automatic placement and fewer than four
   efficiency cores, the primary cap can rise from two to three. The burst threshold
   also changes. Confirm the worker counts. Track late detail per kilometre,
   audio dropouts, available RAM, commit headroom and driving hitches. Reject a
   shorter queue that worsens pacing.
2. **Memory growth after switching modes.** [Target cleanup](../../crates/larp-gpu/src/poolheap.rs#L192)
   already runs by default. Cycle render scale out and back eight times, wait 30
   seconds and compare Textures, AliasPool and deferred releases against the starting
   range. Use `LARP_RESET_TARGET_VIEWS=0` for a separate control. Compare local and
   shared GPU usage separately from process working set, private commit and
   [system headroom](../../crates/larp-gpu/src/pipeline/headroom.rs#L15).
3. **High-end RTX, 3440×1440.** If capped frames alternate short and long,
   compare the [direct presenter](../../crates/larp-gpu/src/frame/cadence.rs#L25)
   with `LARP_PRESENT_GATE=0` at the same cap with frame generation off. Confirm
   the default run reports `gate_held` and `gate_late`. Compare consecutive frame-time
   deltas across both runs. If uncapped traces show the GPU waiting on short
   submissions, test [queue coalescing](../../crates/larp-gpu/src/queue.rs#L689)
   alone with `LARP_QUEUE_COALESCE=1`. Preserve fence boundaries. Check night glass,
   moving shadows and wet roads before crediting any gain.

## Evidence required before changing defaults

Follow the [measurement protocol](performance.md) and [visual checks](../visual-regression.md).
Alternate at least three complete warm runs per build. Keep timed runs capture-free.
Report base FPS separately from displayed estimates, p99 and p99.9 frame times,
adjacent-frame changes and 50/100 ms hitches per minute by route. Include indoor
shadows, day and night city, 180 km/h driving and overcast rain. Compare separate
reference, unchanged repeat and candidate frames and motion clips. Reject incomplete
runs, device loss, shader misses, dropped draws or unexplained visual differences.

Use the [hardware requirements](../../README.md) and check RTX and experimental
RX 6000+ separately. [Engineering lessons](../engineering/lessons.md) record an
8 GB adapter reporting 8017 MiB. They also record that [`LARP_COPY_SLAB_BINS=1`](../../crates/larp-gpu/src/ownedslab.rs#L583)
saved 428 MB of peak VRAM while worsening driving p99 by 19%. Verify
[shader cache eligibility](shader-cache.md) and a warm restart before treating
memory or startup savings as repeatable.
