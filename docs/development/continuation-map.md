# Measuring slow graphics pipeline switches

VODKA 0.9.4 source preview adds a developer option for testing whether selected graphics pipelines are worth preparing before play. The ordinary launch stays unchanged. There is no in-app setting to turn on and no new runtime requirement for players.

This experiment calls `SetPipelineState` on an unsubmitted D3D12 list. It only uses objects that the existing worker and memory policy chose to retain. It never requests a change to rendering, frame generation, the shader cache, or the number of draws. It cannot turn on [Microsoft Advanced Shader Delivery](https://microsoft.github.io/DirectX-Specs/d3d/ExplicitPSDBs.html). That feature consumes a separate driver-compatible precompiled shader database. A successful startup call gives no evidence of a database hit.

## Startup choices

| Value of `LARP_PSO_PREBIND` | Startup behaviour |
| --- | --- |
| Unset | Ordinary launch. Use this for play. |
| `0` | Control for the developer experiment. |
| `1` | Prior experiment. Try every eligible startup object, including compute. |
| `keys:` followed by the generated list | Try at most one eligible graphics object per listed name. |

The [release policy](../../crates/larp-gpu/src/continuation.rs) treats **any** `LARP_PSO_*` variable as a manual renderer override. Use `0` as the control for a comparison with `keys:` or `1` so both runs use the same renderer policy. An ordinary run with the variable absent is a separate reference. A gain over the manual control alone would not justify a change to defaults.

## Select candidates offline

1. Use a separate test installation and matching save copies. Fix the route, driver, device, display, shader preparation, graphics settings and build for all runs. Keep mods, recording and frame generation off. Keep ray tracing, lighting and shadows fixed.
2. In an isolated developer launch environment, set `LARP_PSO_PREBIND=0`, `LARP_PSO_BIND_HANDOFF=0` and `LARP_PSO_BIND_TRACE_US=500`. Leave `LARP_PSO_FIRST_BIND_LOCK` unset to keep the first-use guard on. Capture the text logs of at least two complete, independent walks. Keep each session in a separate file. For a direct runtime launch, `LARP_LOG_FILE` accepts a fresh absolute log path. Check the game closed normally. Keep these logs private.
3. With the repository's Node.js toolchain, run the following commands from the checkout. The first prints a report. The second holds only the selected names in a PowerShell variable.

```powershell
node scripts/pipeline-stalls.mjs --json --limit 128 control1.log control2.log
if ($LASTEXITCODE -ne 0) { throw "Check the training logs" }
$keys = node scripts/pipeline-stalls.mjs --limit 128 control1.log control2.log
if ($LASTEXITCODE -ne 0 -or !$keys) { throw "No usable selection" }
```

The tool reads two to sixteen files locally. It excludes compute, concurrent first uses and events below 500 microseconds. When available, API time takes precedence over wall time. An ordinary 0.9.3 trace provides wall time, which can include waiting. Name selection requires stalls in at least two logs and at least half of all logs. The number of affected logs ranks first, then the lower median of per-run totals among those logs, then the name. Duplicate event streams, detected dropped log events and prewarmed traces are rejected. Check manually that the logs are independent and cover the same scene.

The output uses the actual 32-character graphics blob names. A title pipeline key or shader hash is a different identifier. The list must contain 1 to 512 distinct lowercase names. Invalid input disables the warm-up. A key can be absent on a later run, for example when no pipeline was retained or its description changed. A failed scratch recording stops further attempts and restores the guard for the first live use of that object.

## Separate a slow call from time spent outside it

The first `SetPipelineState` call on each host object needs protection. A second thread may already be waiting when that call finishes. Previously it held the shared lock throughout its own call. For a separate experiment, `LARP_PSO_BIND_HANDOFF=1` checks that object's completion again under the lock. A waiter can then release the lock before its repeat call. A different pipeline sharing the same lock still protects its own first call. Each raw reflection variant has its own first-use guard, including when the early release option is off. This option defaults to off. Keep the guard enabled throughout.

On a separate diagnostic walk, use `LARP_PSO_BIND_TRACE_US=500` and read one finished 0.9.4 log at a time.

```powershell
node scripts/pipeline-stalls.mjs --timing session.log
```

The report separates graphics and compute calls. It groups ordinary calls by first, overlapping first and repeat. Alternative objects use a separate `variant` group because their trace names refer to the base description. The selector excludes those variants. It accepts prewarmed sessions for diagnosis. Training still rejects them. Each reported outer interval is at least 500 microseconds. `slowApi` counts intervals whose inner call also reached 500 microseconds. `slowOuterOnly` counts the rest. `outsideApiUs` is the difference between the recorded totals. It can include scheduling, logging instrumentation and guard overhead. Only the timed region inside the guard contributes to `apiUs`. These are CPU intervals and can overlap. Avoid reading them as GPU duration, pure lock time or saved frame time. The report rejects missing API times, including earlier logs.

## Check the result on new walks

Check the combined case against its control first. Then isolate each change with the same selected names and the same build. Use a separate ordinary launch without either variable as the visual and performance reference.

| Test | `LARP_PSO_PREBIND` | `LARP_PSO_BIND_HANDOFF` |
| --- | --- | --- |
| Manual control | `0` | `0` |
| Combined | Generated list | `1` |
| Startup only | Generated list | `0` |
| Waiting threads only | `0` | `1` |

Use a fresh test shell for each arm. Leave tracing off for both timed arms. Use the same frame interval logging on both. Within a test shell, set `$env:LARP_PSO_PREBIND = '0'` for the control or `$env:LARP_PSO_PREBIND = $keys` for the candidate after generating the list. Launch the same test copy in that shell. Avoid persistent environment changes. Close the test shell afterwards.

* For arms using the list, check the selected count and `PSO prebind: startup totals`. Reject failures or zero successful warm-ups. Compare startup delays and memory at the same point in the scene. A longer warm-up has a cost.
* After one ordinary warm-up, alternate which run goes first. Use four fresh pairs, with two in each order. Never reuse the training walks for scoring. Keep captures separate. Compare average FPS, 1% and 0.1% lows, slowest frames and draws per frame with [frame_report.py](../../scripts/frame_report.py). Worker durations can overlap and cannot be added to a frame saving.
* Check matched frames and motion against the ordinary renderer and unchanged control. Missing work, a different camera or lost lighting disqualifies the result. Follow the [performance guide](performance.md) before proposing a default.

## Verification

```powershell
node --test scripts/tests/pipeline-stalls.test.mjs
cargo test --locked -p larp-gpu --features continuation pipeline::make::prebind
cargo test --locked -p larp-gpu --features continuation first_bind
cargo test --locked -p larp-gpu --features continuation queued_binds
cargo test --locked -p larp-gpu --features continuation raw_variants_reuse
cargo test --locked -p larp-gpu --features continuation pso_bind_trace
cargo test --locked -p larp-gpu --features continuation --test v072_cache_compat
```

The source change leaves the shader compiler, replacement files, blob naming function and graphics state descriptions alone. A different executable can rebuild its startup manifest. Preserve compatible existing caches. No private logs, selected names or compiled databases are distributed with this preview.
