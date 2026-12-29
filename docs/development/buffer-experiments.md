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
