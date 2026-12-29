# Frame experiments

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

A simple hash replacement lost some direct hits in synthetic comparisons. The overflow design keeps the original direct slot on every eviction. A different hash chooses one backup candidate. Both paths check the complete key and the extent of the prior output and current reservation before use. A failed allocation leaves the direct path working. Storage belongs to this call and decoder only. No data is carried into a refit or another list. Every request advances the original raw cursor, even on hits. The output allocation, packing forecast, GPU barriers, root writes on dispatch, geometry, shaders and ray-tracing quality are unchanged. This aims to reduce redundant GPU dispatches. It does not reduce the raw buffer allocation.

### Checks

- Run `cargo test --locked -p larp-gpu --lib --features compiler-trials joint_rt_tests` and repeat with `joint_gpu::retained`, `joint_gpu::tests` and `decode_pack` filters. Repeat the existing joint and packing tests with `continuation`. Run the pipeline manifest tests with and without the feature.
- Deliberately collide 64-bit addresses and vary each root word separately. Verify that every reused location was written by the matching dispatch, that a fresh recording emits its first dispatch and that the next unrelated output stays at its original offset. Include streaming and late reuse after a long unique prefix.
- In a diagnostic pass check the separate first-reuse and first-recovery messages. Compare decoder dispatch counts, recording cost, RT preparation and downstream GPU time on both repeated and unique geometry. A call that never repeats can pay CPU cost without saving GPU work. No gain is assumed.
- Use matched scenes at native 3440 × 1440 with the same high-quality settings, hardware ray tracing, shadows, no mods, no upscaling and no frame generation. Use separate matched reference, control, candidate frames and motion clips for visual review. Include NVIDIA and AMD cards, including 8 GB devices, with a separate lower-resolution comparison only for constrained cards.
- Keep [the performance protocol](performance.md). Alternate clean control and trial runs with one normal warm-up, report average FPS, lows, p95/p99 frame times and missed 16.67 ms budgets. Also check a separate warm restart. Test the combined group with the [buffer experiments](buffer-experiments.md) and repeat without each factor when it regresses.

### Cache impact

Only recording and the exact runtime switch are involved. No new shader, pipeline description, cache version or binary format is introduced. Compare the same warm cache with preparation and runtime separately. See [shader cache](shader-cache.md).
