import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { comparisons, trialPlan, trialCoverage, PlanError } from "../lib/trial-plan.mjs";
import { stepNames, reader } from "../lib/trial-report.mjs";

function report(...samples) {
    const r = reader();
    samples.forEach((values, i) => {
        const fields = stepNames.map(k => k + "=" + (values[k] ?? 0)).join(" ");
        r.feed("INFO larp_gpu::trial_counts: VODKA trials v31 phase=play sample=" + (i + 1) + " " + fields + "\n");
    });
    return r.finish();
}

test("scatter has a matched parent and cannot appear in the ordinary copy group", () => {
    const all = comparisons();
    assert.deepEqual(all.map(p => p.factors), [0, 30, 0, 31, 0, 31, 0, 32, 0, 45]);
    for (const { name, matched } of all) {
        const arm = trialPlan(name);
        const baseline = trialPlan(matched);
        const complete = name.startsWith("complete-");
        const scatter = complete || name.includes("scatter-");
        const direct = complete || name.startsWith("direct-");
        assert.equal(matched, name.replace(/combined$/, "control"));
        assert.equal(arm.scored, false);
        assert.equal(arm.hardwareVerified, false);
        for (const data of [arm.timing, arm.diagnostics, baseline.timing, baseline.diagnostics]) {
            assert.equal(data.set.LARP_RT, "hardware");
            assert.equal(data.set.LARP_NO_MODS, "1");
            assert.equal(data.set.LARP_HEAP_SCATTER, scatter ? "1" : undefined);
            assert.equal(data.set.LARP_FED_DIRECT, direct ? "1" : undefined);
            assert.equal(data.unset.includes("LARP_FED_DIRECT"), !direct);
            assert.ok(data.unset.includes("VODKA_TEST_SLAB_INDEX"));
            for (const key of ["VODKA_TEST_NATIVE_BANDS", "VODKA_TEST_UPLOAD_SEARCH", "LARP_PSO_PREBIND",
                "LARP_PSO_BIND_TRACE_US", "LARP_THIN_TRACE_MS"]) assert.ok(data.unset.includes(key));
            assert.equal(data.unset.includes("LARP_HEAP_SCATTER"), !scatter);
            for (const flag of ["LARP_COPY_SLAB_BINS", "VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS"]) {
                assert.ok(data.unset.includes(flag));
            }
            assert.ok(data.unset.every(k => !Object.hasOwn(data.set, k)));
            assert.equal(data.features.includes("continuation"), false);
        }
        assert.equal(arm.timing.set.LARP_HEAP_SCATTER_GROUP, scatter && name.endsWith("combined") ? "mixed" : undefined);
        assert.equal(arm.timing.set.LARP_THIN_LARGEST_FIRST, name === "complete-combined" ? "reuse" : undefined);
        assert.equal(arm.timing.set.LARP_CBV_SCRATCH_REUSE, name === "complete-combined" ? "index" : undefined);
        assert.equal(arm.timing.set.LARP_RT_TRANSIENT_POOL, name === "complete-combined" ? "combined" : undefined);
        assert.equal(arm.timing.set.LARP_BUFFER_HEAP_SEARCH, name === "complete-combined" ? "combined" : undefined);
        assert.equal(arm.timing.set.LARP_INFLATE_PEERS, complete ? (name === "complete-combined" ? "recover" : "standard") : undefined);
        assert.equal(arm.timing.set.LARP_ROOT_LOOKUP, name === "complete-combined" ? "combined" : undefined);
        assert.equal(arm.timing.set.LARP_TEXTURE_INFO_REUSE, name === "complete-combined" ? "combined" : undefined);
        assert.equal(arm.timing.set.LARP_TEXTURE_BUDGET_READS, name === "complete-combined" ? "masked" : undefined);
        assert.equal(arm.timing.set.LARP_COMPACT_LOOKUP, name === "complete-combined" ? "combined" : undefined);
        assert.equal(arm.timing.set.LARP_MIP_FOOTPRINTS, name === "complete-combined" ? "combined" : undefined);
        assert.equal(arm.timing.set.LARP_MIP_RECORDS, name === "complete-combined" ? "combined" : undefined);
        assert.equal(arm.timing.set.LARP_UPLOAD_HOLDS, name === "complete-combined" ? "staged" : undefined);
        const placed = direct && name.endsWith("combined");
        assert.equal(arm.timing.set.LARP_DIRECT_SLAB_FIT, placed ? "compact" : undefined);
        assert.equal(arm.timing.set.LARP_BARRIER_SEARCH, name.endsWith("combined") ? "combined" : undefined);
        const schedule = complete ? "chunks" : "mixed";
        assert.equal(arm.timing.set.LARP_SNAPSHOT_SCATTER, name.endsWith("combined") ? schedule : undefined);
        assert.ok(arm.timing.unset.includes("LARP_LOG_TRIAL_COUNTS"));
        assert.equal(arm.timing.features.includes("diagnostics"), false);
        assert.deepEqual(arm.diagnostics.set, { ...arm.timing.set, LARP_LOG_TRIAL_COUNTS: "1" });
        assert.ok(arm.diagnostics.features.includes("diagnostics"));
    }
});

test("one-factor changes preserve every other setting including parent features", () => {
    let tried = 0;
    for (const { name, choices } of comparisons()) {
        const base = trialPlan(name).timing.set;
        for (const [key, list] of Object.entries(choices)) {
            for (const value of list) {
                const alt = trialPlan(name + "/" + key + "/" + value);
                const expected = { ...base };
                if (value === "omit") delete expected[key];
                else expected[key] = value;
                assert.equal(alt.matched, name);
                assert.deepEqual(alt.timing.set, expected);
                assert.equal(alt.timing.unset.includes(key), value === "omit");
                assert.equal(alt.timing.set.LARP_HEAP_SCATTER, base.LARP_HEAP_SCATTER);
                if (alt.timing.set.LARP_SNAPSHOT_MERGE) {
                    assert.ok(["slots", "fenced"].includes(alt.timing.set.LARP_SNAPSHOT_SCAN));
                }
                assert.deepEqual(alt.choices, {});
                tried++;
            }
        }
    }
    assert.equal(tried, 667);
});

test("the plan matches the documented initial settings and alternatives", () => {
    const file = readFileSync(new URL("../../docs/development/check-experiments.md", import.meta.url), "utf8");
    const rows = file.split("\n").filter(line => line.startsWith("| `LARP_"));
    const plan = trialPlan("complete-combined");
    const excluded = ["observe", "check", "regions_check", "records", "records_large", "combined_records"];
    const names = [];
    for (const row of rows) {
        const [key, first, ...rest] = row.split("`").filter((_, i) => i % 2);
        names.push(key);
        assert.equal(plan.timing.set[key], first);
        const changed = rest.filter(v => !excluded.includes(v));
        assert.deepEqual(plan.choices[key], ["LARP_SNAPSHOT_SCAN", "LARP_PSO_BIND_HANDOFF"].includes(key) ? changed : ["omit", ...changed]);
    }
    assert.deepEqual(names, plan.factors);
});

test("invalid comparisons cannot set quality, unsupported, inactive or diagnostic options", () => {
    for (const name of [
        "combined/LARP_SNAPSHOT_SCAN/omit", "scatter-combined/LARP_SNAPSHOT_SCAN/omit",
        "complete-combined/LARP_PSO_BIND_HANDOFF/omit", "complete-combined/LARP_PSO_FIRST_BIND_LOCK/0",
        "complete-combined/LARP_PSO_PREBIND/1", "complete-combined/LARP_THIN_LARGEST_FIRST/0",
        "direct-scatter-combined/LARP_CBV_SCRATCH_REUSE/index", "combined/LARP_PSO_BIND_HANDOFF/wide",
        "scatter-combined/LARP_DIRECT_SLAB_FIT/compact", "direct-combined/LARP_FED_DIRECT/omit",
        "direct-control/LARP_DIRECT_SLAB_FIT/hint", "direct-combined/LARP_HEAP_SCATTER_GROUP/vector",
        "direct-scatter-combined/LARP_SNAPSHOT_SCAN/omit", "direct-combined/LARP_SNAPSHOT_SCAN/omit",
        "", null, "Combined", "control/LARP_RT_BUILD_ORDER/omit", "combined/",
        "combined/LARP_HEAP_SCATTER_GROUP/vector", "combined/LARP_RT_BUILD_ORDER/check",
        "combined/LARP_SEND_AS_PREPARED_SEARCH/regions_check", "combined/LARP_INFLATE_REUSE/records",
        "combined/LARP_RT_TRIANGLE_COPIES/tiles/omit", "combined/LARP_RT/off", "combined/LARP_NO_MODS/0",
        "scatter-combined/LARP_HEAP_SCATTER/omit", "combined/__proto__/omit", "combined/LARP_CLAMP_SINGLE/all",
    ]) assert.throws(() => trialPlan(name), PlanError);
});

test("coverage separates requested shader variants, shared paths, checks and unrelated work", () => {
    const arm = "combined/LARP_RT_TRIANGLE_COPIES/tiles";
    const first = { TRI_LINEAR: 3, ORDER_CHECK: 7, PACK_WORDS: 1, HEAP_GROUPS: 7, RT_LOOKUP_THREE: 4 };
    const input = report(first, {
        ...first, TRI_TILES: 15, TRI_GENERIC: 1, TRI_LINEAR: 5, ORDER_RUNS: 5, TARGET_DEFERRED: 1, SPAN_BACK: 6,
    });
    const one = trialCoverage(arm, report(first));
    assert.equal(one.afterFirstSample, null);
    assert.equal(one.cumulative.sharedLinear, true);
    assert.equal(one.cumulative.programs[0].seen, false);
    assert.deepEqual(one.cumulative.programs[1].other, ["words"]);
    assert.equal(one.cumulative.programs[2].seen, true);
    assert.equal(one.cumulative.programs[3].seen, false);
    const pos = trialCoverage("combined/LARP_RT_POSITION_READS/striped", report({ POS_ADJACENT: 1 }, {
        POS_ADJACENT: 1, POS_STRIPED: 2, POS_WIDE: 1,
    }));
    assert.deepEqual(pos.cumulative.programs[3].other, ["adjacent"]);
    assert.equal(pos.afterFirstSample.programs[3].seen, true);
    assert.deepEqual(pos.afterFirstSample.programs[3].other, []);
    const direct = trialCoverage("direct-combined", report({ DS_JOIN: 2 }, {
        DS_JOIN: 2, DS_COMPACT: 4, DS_JOINED: 1, DS_NEW: 1,
    }));
    assert.deepEqual(direct.cumulative.programs[4].other, ["join"]);
    assert.equal(direct.afterFirstSample.programs[4].seen, true);
    assert.deepEqual(direct.afterFirstSample.programs[4].recorded, ["compact"]);
    const barriers = trialCoverage("combined", report({ BS_TEXTURE: 5 }, {
        BS_TEXTURE: 5, BS_COMBINED: 9, BS_PREFIX: 4, BS_CHECK: 14, BS_SOURCE: 2,
    }));
    assert.deepEqual(barriers.cumulative.programs[5].other, ["texture"]);
    assert.equal(barriers.afterFirstSample.programs[5].seen, true);
    assert.deepEqual(barriers.afterFirstSample.programs[5].recorded, ["combined"]);
    assert.equal(trialCoverage("combined", report({ BS_CHECK: 1 })).cumulative.programs[5].seen, false);
    const aligned = trialCoverage("combined", report({ SS_ORIGINAL: 2, SS_CLEAN: 6 }));
    assert.equal(aligned.cumulative.programs[6].seen, false);
    const snapshots = trialCoverage("combined", report({ SS_TRIMMED: 2 }, {
        SS_TRIMMED: 2, SS_MIXED: 1, SS_SLOTS: 64, SS_COPIES: 2, SS_BYTES: 5,
    }));
    assert.deepEqual(snapshots.cumulative.programs[6].other, ["trimmed"]);
    assert.equal(snapshots.afterFirstSample.programs[6].seen, true);
    assert.deepEqual(snapshots.afterFirstSample.programs[6].recorded, ["mixed"]);
    const compact = trialCoverage("complete-combined", report({ SS_MIXED: 1, SS_FALLBACK: 1 }, {
        SS_MIXED: 1, SS_FALLBACK: 1, SS_CHUNKS: 1, SS_CHUNK_SLOTS: 32, SS_CHUNK_ENTRIES: 32,
    }));
    assert.deepEqual(compact.cumulative.programs[6].other, ["mixed"]);
    assert.equal(compact.afterFirstSample.programs[6].seen, true);
    assert.equal(trialCoverage("complete-combined", report({ SS_CLEAN: 1, SS_MIXED: 1 })).cumulative.programs[6].seen, false);
    assert.deepEqual(trialCoverage("combined", report({ DS_HINT: 4 })).cumulative.otherWork, ["LARP_DIRECT_SLAB_FIT"]);
    assert.deepEqual(one.cumulative.otherWork, ["LARP_HEAP_SCATTER_GROUP"]);
    assert.ok(one.cumulative.observed.includes("LARP_RT_BUILD_ORDER"));
    assert.deepEqual(one.cumulative.unavailableInDiagnostics, ["LARP_RT_INSTANCE_TABLE arrays"]);
    const result = trialCoverage(arm, input);
    assert.equal(result.scored, false);
    assert.equal(result.configurationVerified, false);
    assert.equal(result.hardwareVerified, false);
    const after = result.afterFirstSample;
    assert.deepEqual(after.programs[0].recorded, ["tiles"]);
    assert.equal(after.programs[0].seen, true);
    assert.equal(after.programs[2].seen, false);
    assert.deepEqual(after.familyWork, ["LARP_RT_TRIANGLE_COPIES", "LARP_RT_BUILD_ORDER"]);
    assert.deepEqual(after.fallback, ["LARP_RT_TRIANGLE_COPIES"]);
    assert.deepEqual(after.buildWork, { inline: false, runs: true, borrowed: true, scratch: true });
    assert.deepEqual(after.otherWork, []);
    assert.deepEqual(trialCoverage("control", input).cumulative.unavailableInDiagnostics, []);
});

test("complete comparisons preserve cache identity and separate work from requested options", () => {
    for (const name of ["complete-control", "complete-combined", "complete-combined/LARP_PSO_BIND_HANDOFF/0"]) {
        const plan = trialPlan(name);
        for (const arm of [plan.timing, plan.diagnostics]) {
            assert.equal(arm.set.LARP_HEAP_SCATTER, "1");
            assert.equal(arm.set.LARP_FED_DIRECT, "1");
            assert.equal(arm.set.LARP_PSO_FIRST_BIND_LOCK, "1");
            assert.equal(arm.set.LARP_THIN_STEAL_SMALLEST, "1");
            assert.equal(arm.set.LARP_PSO_BIND_HANDOFF, name === "complete-combined" ? "spread" : "0");
            assert.equal(arm.unset.includes("LARP_PSO_BIND_HANDOFF"), false);
        }
    }
    const trace = trialCoverage("complete-combined", report({
        TURN_ORIGINAL: 7, QUEUE_LOOKUP: 6, CBV_CHECKED: 1, CBV_WINDOW: 3,
    }, {
        TURN_ORIGINAL: 7, TURN_SPREAD: 2, TURN_RELEASE: 1, QUEUE_LOOKUP: 6, QUEUE_STOP: 1, QUEUE_BACK: 2,
        CBV_CHECKED: 1, CBV_WINDOW: 3, CBV_INDEX: 1, CBV_REUSED: 1,
    }));
    assert.deepEqual(trace.cumulative.programs[7].other, ["0"]);
    const d = trace.afterFirstSample;
    assert.equal(d.programs[7].unit, "lock turns");
    assert.equal(d.programs[7].seen, true);
    assert.deepEqual(d.programs[7].other, []);
    assert.equal(d.earlyUnlock, true);
    assert.deepEqual(d.queueWork, { order: false, rank: false, lookup: false, stopped: true, edge: true });
    assert.equal(d.constantWork.group, true);
    assert.equal(d.constantWork.reused, true);
    const weak = trialCoverage("complete-combined", report({ CBV_WINDOW: 1, QUEUE_RANK: 1, TURN_SPREAD: 1 })).cumulative;
    assert.equal(weak.constantWork.group, false);
    assert.equal(weak.constantWork.reused, false);
    assert.equal(weak.queueWork.stopped, false);
    assert.equal(weak.queueWork.edge, false);
    assert.equal(weak.earlyUnlock, false);
    const original = trialCoverage("complete-control", report({ TURN_ORIGINAL: 1 })).cumulative;
    assert.deepEqual(original.otherWork, []);
    assert.equal(original.programs[7].seen, true);
    assert.deepEqual(trialCoverage("combined", report({ QUEUE_SORT: 1 })).cumulative.otherWork, ["LARP_THIN_LARGEST_FIRST"]);
});

test("coverage requires current gameplay records and cannot treat a missing count as active", () => {
    const r = report({});
    for (const value of [null, { ...r, phase: "prepare" }, { ...r, format: "vodka-trials-v30" }]) {
        assert.throws(() => trialCoverage("control", value), PlanError);
    }
    delete r.cumulative.counts.TRI_TILES;
    assert.throws(() => trialCoverage("control", r), PlanError);
});

test("the complete RT pair keeps texture exclusions and separates work from requests", () => {
    const key = "LARP_RT_TRANSIENT_POOL";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "combined");
    assert.deepEqual(arm.choices[key], ["omit", "locks", "sample", "empty", "borrow"]);
    for (const p of ["combined", "direct-scatter-combined", "complete-control"]) {
        assert.ok(trialPlan(p).diagnostics.unset.includes(key));
    }
    assert.throws(() => trialPlan("complete-combined/" + key + "/off"), PlanError);
    const a = { DETAIL_COARSER: 1, DETAIL_CHOICES: 10, DETAIL_SAMPLES: 1, RTP_FIT: 8, RTP_SHARED: 1 };
    const b = { ...a, DETAIL_SAMPLES: 2, DETAIL_CHOICES: 11, RTP_EMPTY: 1, RTP_LOCAL: 5, RTP_ELIGIBLE: 2 };
    const seen = trialCoverage("complete-combined", report(a, b));
    assert.deepEqual(seen.afterFirstSample.transientWork, {
        local: true, skipped: true, loan: false, eligible: true,
    });
    assert.equal(seen.textureDetail.status, "coarser");
    assert.equal(seen.scored, false);
    assert.equal(seen.textureDetail.finalGuardVerified, false);
    assert.deepEqual(trialCoverage("complete-control", report({ RTP_LOAN: 1 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report({ RTP_FIT: 1 })).cumulative.observed.includes(key));
});

test("the heap comparison treats search, skips and refill as distinct", () => {
    const key = "LARP_BUFFER_HEAP_SEARCH";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "combined");
    assert.deepEqual(arm.choices[key], ["omit", "search", "bounds", "prefix", "refill"]);
    assert.ok(trialPlan("complete-control").timing.unset.includes(key));
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const a = { BH_LINEAR: 10, BH_PREFIX: 1, DETAIL_COARSER: 1 };
    const b = { ...a, BH_LINEAR: 20, BH_BOUND: 5, BH_REFILL: 8 };
    const seen = trialCoverage("complete-combined", report(a, b));
    assert.deepEqual(seen.afterFirstSample.heapWork, { bounded: true, prefix: false, refill: true });
    assert.equal(seen.textureDetail.status, "coarser");
    assert.equal(seen.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report({ BH_PREFIX: 1 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report({ BH_LINEAR: 1 })).cumulative.observed.includes(key));
});

test("the peer control includes both early checks with only the extra probe varied", () => {
    const key = "LARP_INFLATE_PEERS";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "recover");
    assert.deepEqual(arm.choices[key], ["omit", "ready", "fresh", "standard"]);
    assert.equal(trialPlan("complete-control").diagnostics.set[key], "standard");
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const first = { ZLIB_WATCH: 10, ZLIB_READ: 4, ZLIB_FRESH: 3, ZLIB_READY: 1 };
    const observed = trialCoverage("complete-combined", report(first, {
        ...first, ZLIB_SPARE: 7, ZLIB_DONE: 1, ZLIB_BYTES: 117, ZLIB_BUSY: 2,
    }));
    assert.deepEqual(observed.afterFirstSample.peerWork, {
        beforeRead: false, beforeDecode: false, fresh: false, spare: true, ready: false, completed: true,
    });
    assert.ok(observed.afterFirstSample.familyWork.includes(key));
    assert.equal(observed.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ ZLIB_DONE: 1 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report(first)).cumulative.observed.includes(key));
});

test("root layout coverage needs reuse or a peer, independent of stamp activity", () => {
    const key = "LARP_ROOT_LOOKUP";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "combined");
    assert.deepEqual(arm.choices[key], ["omit", "scratch", "probe"]);
    assert.equal(trialPlan("complete-control").diagnostics.set[key], undefined);
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const first = { LAYOUT_LOOKUP: 10, LAYOUT_BUFFERS: 15, LAYOUT_CREATE: 6 };
    const observed = trialCoverage("complete-combined", report(first, {
        ...first, LAYOUT_PARAMS: 3, LAYOUT_REPACK: 1, LAYOUT_QUIET: 12, LAYOUT_PROBE: 5, LAYOUT_BUSY: 2,
    }));
    assert.deepEqual(observed.afterFirstSample.layoutWork, {
        parameters: true, samplers: false, repack: true, probe: true, matched: false,
    });
    assert.ok(observed.afterFirstSample.familyWork.includes(key));
    assert.equal(observed.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ LAYOUT_PEER: 1 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report(first)).cumulative.observed.includes(key));
});

test("texture metadata work depends on local hits or replacements", () => {
    const key = "LARP_TEXTURE_INFO_REUSE";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "combined");
    assert.deepEqual(arm.choices[key], ["omit", "local", "rolling"]);
    assert.equal(trialPlan("complete-control").diagnostics.set[key], undefined);
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const first = { TX_QUERY: 10, TX_DRIVER: 6, TX_SHARED: 4, TX_CLEAR: 1 };
    const observed = trialCoverage("complete-combined", report(first, {
        ...first, TX_QUERY: 20, TX_LOCAL: 4, TX_DRIVER: 12, TX_REPLACE: 6,
    }));
    assert.deepEqual(observed.afterFirstSample.textureInfoWork, {
        local: true, driver: true, clear: false, replaced: true, bypassed: false,
    });
    assert.ok(observed.afterFirstSample.familyWork.includes(key));
    assert.equal(observed.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ TX_LOCAL: 2 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report(first)).cumulative.observed.includes(key));
});

test("budget coverage keeps full and pending reads out of shortcut counts", () => {
    const key = "LARP_TEXTURE_BUDGET_READS";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "masked");
    assert.deepEqual(arm.choices[key], ["omit", "combined", "exact", "audit", "totals", "pages"]);
    assert.equal(trialPlan("complete-control").diagnostics.set[key], undefined);
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const first = { TB_TOTAL_FULL: 9, TB_PAGE_FULL: 12 };
    const observed = trialCoverage("complete-combined", report(first, {
        ...first, TB_TOTAL_FAST: 14, TB_PAGE_FULL: 17, TB_PAGE_DUE: 2,
    }));
    assert.deepEqual(observed.afterFirstSample.budgetReadWork, {
        totals: true, totalsDue: false, pages: false, pagesDue: true,
    });
    assert.ok(observed.afterFirstSample.familyWork.includes(key));
    assert.equal(observed.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ TB_PAGE_FAST: 2 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report(first)).cumulative.observed.includes(key));
});

test("compaction coverage requires an indexed or repeated lookup", () => {
    const key = "LARP_COMPACT_LOOKUP";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "combined");
    assert.deepEqual(arm.choices[key], ["omit", "buckets", "recent"]);
    assert.equal(trialPlan("complete-control").diagnostics.set[key], undefined);
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const first = { CR_LINEAR: 9, CR_ORIGINAL: 45, CR_PROBES: 45 };
    const observed = trialCoverage("complete-combined", report(first, {
        ...first, CR_INDEXED: 14, CR_ORIGINAL: 60, CR_PROBES: 47, CR_CHECKED: 14,
    }));
    assert.deepEqual(observed.afterFirstSample.compactLookupWork, {
        indexed: true, repeated: false, checked: true,
    });
    assert.ok(observed.afterFirstSample.familyWork.includes(key));
    assert.equal(observed.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ CR_REPEATED: 2 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report(first)).cumulative.observed.includes(key));
});

test("mip coverage distinguishes layer reuse from exact worker hits", () => {
    const key = "LARP_MIP_FOOTPRINTS";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "combined");
    assert.deepEqual(arm.choices[key], ["omit", "exact", "layers"]);
    assert.equal(trialPlan("complete-control").diagnostics.set[key], undefined);
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const first = { FP_DRIVER: 9, FP_BYPASS: 45 };
    const observed = trialCoverage("complete-combined", report(first, {
        ...first, FP_EXACT: 14, FP_UPLOAD: 14, FP_CHECKED: 14,
    }));
    assert.deepEqual(observed.afterFirstSample.mipFootprintWork, {
        exact: true, layers: false, checked: true, uploads: true, readbacks: false,
    });
    assert.ok(observed.afterFirstSample.familyWork.includes(key));
    assert.equal(observed.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ FP_LAYER: 2 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report(first)).cumulative.observed.includes(key));
});

test("readback coverage requires a compact record or an active search or reuse path", () => {
    const key = "LARP_MIP_RECORDS";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "combined");
    assert.deepEqual(arm.choices[key], ["omit", "compact", "reuse", "scan", "bands"]);
    assert.equal(trialPlan("complete-control").diagnostics.set[key], undefined);
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const first = { MR_FULL: 9, MR_BYTES: 45 };
    const observed = trialCoverage("complete-combined", report(first, {
        ...first, MR_DENSE: 14, MR_REUSE: 1, MR_BANDS: 42,
    }));
    assert.deepEqual(observed.afterFirstSample.mipRecordWork, {
        compact: true, reuse: true, scan: false, bands: true,
    });
    assert.ok(observed.afterFirstSample.familyWork.includes(key));
    assert.equal(observed.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ MR_ADVANCE: 2 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report(first)).cumulative.observed.includes(key));
});

test("detile writes keep older shape comparisons and separate actual reductions", () => {
    const key = "LARP_DETILE_GROUP";
    for (const name of ["combined", "scatter-combined", "direct-combined", "direct-scatter-combined"]) {
        const plan = trialPlan(name);
        assert.equal(plan.timing.set[key], "format");
        assert.deepEqual(plan.choices[key], ["omit", "tile"]);
        assert.throws(() => trialPlan(name + "/" + key + "/words"), PlanError);
    }
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "combined");
    assert.deepEqual(arm.choices[key], ["omit", "format", "tile", "words"]);
    assert.ok(trialPlan("complete-control").diagnostics.unset.includes(key));
    const first = { DW_FULL: 2, DW_WORDS: 29 };
    const c = trialCoverage("complete-combined", report(first, {
        ...first, DW_PARTIAL: 1, DW_SAME: 1, TILED_UPLOADS: 2,
    }));
    assert.deepEqual(c.cumulative.detileWork, { tiled: true, skipped: true, partial: true });
    assert.deepEqual(c.afterFirstSample.detileWork, c.cumulative.detileWork);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ DW_PARTIAL: 1 })).cumulative.otherWork, [key]);
    assert.deepEqual(trialCoverage("complete-combined", report({ TILED_UPLOADS: 2 })).cumulative.detileWork,
        { tiled: true, skipped: false, partial: false });
});

test("upload hold coverage counts savings separately from first occurrences", () => {
    const key = "LARP_UPLOAD_HOLDS";
    const arm = trialPlan("complete-combined");
    assert.equal(arm.timing.set[key], "staged");
    assert.deepEqual(arm.choices[key], ["omit", "combined", "busy", "refs", "small", "move", "widths"]);
    assert.equal(trialPlan("complete-control").diagnostics.set[key], undefined);
    assert.ok(trialPlan("direct-scatter-combined").timing.unset.includes(key));
    const first = { UH_FIRST: 9, UH_INLINE: 5 };
    const observed = trialCoverage("complete-combined", report(first, {
        ...first, UH_SCRATCH: 3, UH_MOVE: 9, UH_QUERIES: 1,
    }));
    assert.deepEqual(observed.afterFirstSample.uploadHoldWork, {
        sources: false, outputs: true, transfers: true, widths: true,
    });
    assert.ok(observed.afterFirstSample.familyWork.includes(key));
    assert.equal(observed.scored, false);
    assert.deepEqual(trialCoverage("complete-control", report(first)).cumulative.otherWork, []);
    assert.deepEqual(trialCoverage("complete-control", report({ UH_SOURCE: 1 })).cumulative.otherWork, [key]);
    assert.ok(trialCoverage("complete-combined", report(first)).cumulative.observed.includes(key));
});

test("the recovery arm preserves a ready comparison and requires a successful destination", () => {
    const key = "LARP_INFLATE_PEERS";
    const old = trialPlan("complete-combined/" + key + "/ready");
    assert.equal(old.timing.set[key], "ready");
    assert.equal(old.matched, "complete-combined");
    assert.deepEqual(trialPlan("combined").timing.set[key], undefined);
    const first = { ZLIB_FAILURE_PROBE: 9, ZLIB_DEFER: 4, ZLIB_RESUME: 2, ZLIB_PIN: 3 };
    const second = { ...first, ZLIB_RECOVERED: 1, ZLIB_DONE: 1 };
    const x = trialCoverage("complete-combined", report(first, second));
    assert.deepEqual(x.afterFirstSample.decodeRecoveryWork, { available: false, retained: false, completed: true });
    assert.deepEqual(x.cumulative.decodeRecoveryWork, { available: true, retained: true, completed: true });
    assert.ok(x.afterFirstSample.familyWork.includes(key));
    const d = trialCoverage("complete-combined", report(first)).cumulative;
    assert.ok(d.observed.includes(key));
    assert.equal(d.decodeRecoveryWork.completed, false);
});

test("the worker comparison preserves local reuse and distinguishes transfers from checks", () => {
    const key = "LARP_INFLATE_REUSE";
    assert.equal(trialPlan("complete-combined").timing.set[key], "workers");
    for (const value of ["workers64", "both"]) {
        const alt = trialPlan("complete-combined/" + key + "/" + value);
        assert.equal(alt.timing.set[key], value);
        assert.equal(alt.matched, "complete-combined");
    }
    for (const name of ["combined", "scatter-combined", "direct-combined", "direct-scatter-combined"]) {
        const ref = trialPlan(name);
        assert.equal(ref.timing.set[key], "both");
        assert.deepEqual(ref.choices[key], ["omit", "entries", "spares", "scratch", "combined"]);
        assert.throws(() => trialPlan(name + "/" + key + "/workers"), PlanError);
    }
    const first = { SP_POST: 9, SP_CHECK: 4, SP_BUSY: 2, SP_LARGE: 4 };
    const second = { ...first, SP_TAKE: 1, SP_BYTES: 131072 };
    const x = trialCoverage("complete-combined", report(first, second));
    assert.deepEqual(x.afterFirstSample.loanWork, { transferred: true, oversized: false, busy: false });
    assert.deepEqual(x.cumulative.loanWork, { transferred: true, oversized: true, busy: true });
    assert.ok(x.afterFirstSample.familyWork.includes(key));
    const d = trialCoverage("complete-combined", report(first)).cumulative;
    assert.equal(d.loanWork.transferred, false);
});

test("the fused comparison keeps the two-set control and identifies actual paired work", () => {
    const key = "LARP_PSO_HOLD_REUSE";
    const ref = trialPlan("complete-combined/" + key + "/combined");
    assert.equal(ref.timing.set[key], "combined");
    assert.equal(ref.matched, "complete-combined");
    assert.equal(trialPlan("complete-combined").timing.set[key], "fused");
    for (const name of ["combined", "scatter-combined", "direct-combined", "direct-scatter-combined"]) {
        assert.equal(trialPlan(name).timing.set[key], "combined");
        assert.throws(() => trialPlan(name + "/" + key + "/fused"), PlanError);
    }
    const first = { PH_DIRECT: 9, PH_ROOT: 4, PH_FRESH: 2, PH_DUAL: 4 };
    const second = { ...first, PH_DUAL: 5, PH_UPGRADE: 1 };
    const x = trialCoverage("complete-combined", report(first, second));
    assert.deepEqual(x.afterFirstSample.pipelineRecordWork, { paired: true, fresh: false, upgraded: true });
    assert.deepEqual(x.cumulative.pipelineRecordWork, { paired: true, fresh: true, upgraded: true });
    assert.ok(x.afterFirstSample.familyWork.includes(key));
    const d = trialCoverage("complete-combined", report({ PH_ROOT: 1, PH_DIRECT: 1 })).cumulative;
    assert.equal(d.pipelineRecordWork.paired, false);
});

test("heap search coverage distinguishes checked misses from work avoided", () => {
    const key = "LARP_TEXTURE_BUDGET_READS";
    const checked = "complete-combined/" + key + "/audit";
    for (const mode of ["combined", "exact", "audit"]) {
        const arm = trialPlan("complete-combined/" + key + "/" + mode);
        assert.equal(arm.timing.set[key], mode);
        assert.equal(arm.matched, "complete-combined");
    }
    const a = trialCoverage(checked, report({ TM_REQUESTS: 4, TM_VISITS: 9, TM_AUDIT: 5 }));
    assert.deepEqual(a.cumulative.textureSearchWork, { requested: true, skipped: false, audited: true });
    assert.equal(a.scored, false);
    const first = { TM_REQUESTS: 3, TM_VISITS: 7, TM_SKIP: 4 };
    const b = trialCoverage("complete-combined", report(first, {
        ...first, TM_REQUESTS: 8, TM_VISITS: 16, TM_SKIP: 6,
    }));
    assert.deepEqual(b.afterFirstSample.textureSearchWork, { requested: true, skipped: true, audited: false });
    assert.ok(b.afterFirstSample.familyWork.includes(key));
    assert.throws(() => trialPlan("complete-combined/" + key + "/masked"), PlanError);
});

test("partial release coverage retains the full-batch comparison and separates pressure", () => {
    const key = "LARP_UPLOAD_HOLDS";
    for (const mode of ["combined", "busy"]) {
        const arm = trialPlan("complete-combined/" + key + "/" + mode);
        assert.equal(arm.timing.set[key], mode);
        assert.equal(arm.matched, "complete-combined");
    }
    const first = { RQ_CHECKED: 3, RQ_PRESSURE: 2 };
    const a = trialCoverage("complete-combined", report(first, {
        ...first, RQ_CHECKED: 7, RQ_STEPS: 2, RQ_BATCHES: 1, RQ_BYTES: 8388608,
    }));
    assert.deepEqual(a.afterFirstSample.releaseWork, { checked: true, staged: true, pressure: false });
    assert.ok(a.afterFirstSample.familyWork.includes(key));
    assert.equal(a.scored, false);
    const b = trialCoverage("complete-combined/" + key + "/busy", report(first));
    assert.deepEqual(b.cumulative.releaseWork, { checked: true, staged: false, pressure: true });
    assert.throws(() => trialPlan("complete-combined/" + key + "/staged"), PlanError);
});
