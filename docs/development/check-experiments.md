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
| Diagnostic tools | 11 pipeline tests, 7 PresentMon tests and 5 verification tests |
| Default | 47 GPU library tests and 8 streaming tests |
| Continuation | 60 GPU library tests and 8 streaming tests |
| Combined development build | 94 GPU library tests |
| WARP | Five separate exact tests with their completion messages |
| Runtime | Cargo checks the CLI with compiler trials, trials plus diagnostics and continuation separately |

A successful run reports 222 Rust test executions including repeated controls, 23 Node tests, three compile checks and `hardwareVerified: false`. The selector checks exact test names and totals, rejects skipped or missing tests, and stops at the first failure. Reproduce a failed stage with its listed arguments. Repair the failing path, repeat its focused tests, then repeat the complete command. Keep the outputs private.

The [queue test](buffer-experiments.md#check-queue-order-on-warp) uses CPU-controlled completion on two private fences and observes progress on direct and copy queues. The [software readback tests](frame-experiments.md#software-direct-readback) check actual Direct3D compute output against synthetic references when run on Windows. They do not perform ray traversal or measure frame rate. [Physical adapter checks](buffer-experiments.md) are separate. A passing development check gives no release approval.

## Combined hardware comparison

Build one private `compiler-trials` binary without `continuation` and record its digest. Use exactly this binary for both arms with isolated saves and settings. Start each arm in a fresh process on the same adapter. For both arms use hardware RT, all original shadows and graphics, native 3440 × 1440, no mods, no upscaling and no frame generation. Verify the internal render resolution and output mode. Use `LARP_RT=hardware` and `LARP_NO_MODS=1` in both arms. Leave joint, packing, tracing, counter collection and observation switches unset.

For the control, leave every switch below unset. For the first combined comparison use all twelve values. These values define an unscored starting configuration.

| Switch | Combined value | Compare if this factor regresses |
| --- | --- | --- |
| `LARP_COPY_SLAB_SEARCH` | `bound` | `rank`, then separate `rescue` and `join` memory trials |
| `LARP_COPY_SLAB_BATCH` | `native` | Check actual device support and eligible groups separately |
| `LARP_TIGHT_HASH_BUFFERS` | `1` | Check driver support and padding with `observe` separately |
| `LARP_PIPELINE_BLOB_READ` | `borrow` | Compare cold creation and warm cache loading separately |
| `LARP_RT_DECODE_REUSE` | `compact` | `spill`, `adaptive`, `direct` |
| `LARP_RT_DECODE_DISPATCH` | `both` | `indices`, `positions`, `dense`, `tail`, `grow` |
| `LARP_RT_INPUT_WRITES` | `span` | `changed`, `word` |
| `LARP_ROOT_CONSTANT_SCAN` | `both` | `index`, `groups` |
| `LARP_PSO_HOLD_REUSE` | `combined` | `paired`, `roots`, `repeat`, `eager` |
| `LARP_INFLATE_REUSE` | `both` | `entries`, `spares` |
| `LARP_RESIDENCY_TRACKING` | `combined` | `drain`, `split`, `timeline`, `probe` |
| `LARP_DETILE_GROUP` | `format` | `tile`, ordinary and grouped copies |

1. Confirm the trial build and actual paths in a separate diagnostic run. Distinguish an exercised feature, a supported but unused path, an unsupported fallback and missing evidence. A selected switch alone cannot show which path ran.
2. Follow the [performance protocol](performance.md). Match scene, save, camera route, driver, display, thermal conditions and cache state. Check preparation separately. Use one normal warm-up, then compare control against itself before alternating control and combined runs. Retain at least three valid runs per arm. Repeat a separate warm restart.
3. Keep scored runs free of tracing and captures. Record average base FPS, 1% lows, frame-time p50, p95, p99 and maximum, missed 16.67 ms budgets, hitch counts, local and shared memory peaks, and run-to-run spread. Do not pool different adapters, display modes or resolutions. Use [PresentMon](frame-experiments.md#inspect-slow-frames-with-intel-presentmon) only for separate diagnosis.
4. Review matched reference, control and candidate images plus separate motion clips. Inspect textures, shadows, lighting, reflections, geometry and motion. Test NVIDIA RTX and AMD RX 6000 or later, including an 8 GB device. If necessary, test reduced resolution on the constrained device as a separate comparison with unchanged quality settings.
5. If any result regresses, remove one factor at a time from the same complete group to locate interactions. Test the implicated alternatives with the remaining factors fixed. Repair the cause, repeat the focused test and the combined comparison, and keep the failed runs. Require credible speed and visual evidence before proposing a default change.

The twelve development switches affect runtime behavior only. Keep the same prepared programs and driver for warm comparisons. A separate executable can change startup identity. Never reuse evidence from a different build as if it tested this one.
