import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { names, allNames, recordingNames, transferNames, routeNames, submissionNames, detailNames, buildNames, blockNames, positionNames, directNames, barrierNames, scatterNames, workerNames, chunkNames, transientNames, heapNames, peerNames, layoutNames, textureInfoNames, budgetReadNames, compactNames, footprintNames, recordNames, commandNames, holdNames, recoveryNames, loanNames, bindingNames, maskNames, stepNames, reader, TrialError } from "../lib/trial-report.mjs";

function sample(n, values = {}, phase = "play") {
    const title = "2026-01-01T00:00:05Z  INFO larp_gpu::trial_counts: VODKA trials v1";
    return [title, "phase=" + phase, "sample=" + n,
        ...names.map(k => k + "=" + (values[k] ?? 0))].join(" ") + "\r\n";
}

function read(log, step = 4096) {
    const parser = reader();
    for (let i = 0; i < log.length; i += step) parser.feed(log.slice(i, i + step));
    return parser.finish();
}

test("separate unobserved work from fallback and actual work", () => {
    const base = read(sample(1, {}, "prepare"));
    assert.equal(base.phase, "prepare");
    assert.equal(base.samples, 1);
    assert.equal(base.scored, false);
    assert.equal(base.hardwareVerified, false);
    assert.equal(base.afterFirstSample, null);
    assert.equal(base.cumulative.unseen.length, 12);
    assert.deepEqual(base.cumulative.work, []);
    assert.deepEqual(base.cumulative.fallback, []);
    const all = read(sample(1, Object.fromEntries(names.map(k => [k, 1])))).cumulative;
    assert.equal(names.length, 44);
    assert.equal(new Set(names).size, 44);
    assert.equal(all.work.length, 12);
    assert.equal(new Set(all.work).size, 12);
    assert.deepEqual(all.unseen, []);
    const gap = read(sample(1, { RT_SMALL_GAP: 82, HASH_REFUSED: 1 })).cumulative;
    assert.deepEqual(gap.fallback, ["LARP_TIGHT_HASH_BUFFERS", "LARP_RT_DECODE_DISPATCH"]);
    assert.deepEqual(gap.work, []);
    assert.equal(gap.unseen.length, 10);
});

test("cumulative totals and later activity keep integer precision", () => {
    const key = "LARP_RT_DECODE_DISPATCH";
    const a = 1n << 55n;
    const full = (1n << 64n) - 1n;
    const first = { BLOB_BORROW_BYTES: full, RT_INDEX_ROWS: a, RT_SMALL_GAP: 3 };
    const result = read(sample(1, first) + sample(2, { ...first, RT_INDEX_ROWS: a + 1n }) +
        sample(3, { ...first, RT_INDEX_ROWS: a + 3n, RT_POSITION_ROWS: 17, RT_GROUPS: 2 }));
    assert.equal(result.samples, 3);
    assert.equal(result.cumulative.counts.BLOB_BORROW_BYTES, full.toString());
    assert.equal(result.cumulative.indirectUploadBytes, ((a + 20n) * 48n).toString());
    assert.equal(result.afterFirstSample.indirectUploadBytes, "960");
    assert.deepEqual(result.afterFirstSample.work, [key]);
    assert.deepEqual(result.cumulative.fallback, [key]);
    assert.deepEqual(result.afterFirstSample.fallback, []);
    assert.equal(result.afterFirstSample.counts.BLOB_BORROW_BYTES, "0");
});

test("line boundaries and unrelated private text do not affect totals", () => {
    const value = sample(1, { PSO_REMEMBERED: 173, PSO_ROOT: 19 }) +
        sample(2, { PSO_REMEMBERED: 208, PSO_ROOT: 20 });
    const expected = read(value);
    for (const size of [1, 2, 3, 17, 128, 1019, 4096]) {
        const log = "private placeholder\r\n" + value + "end of private data\n";
        const parsed = read(log, size);
        assert.deepEqual(parsed, expected);
        assert.deepEqual(read(log.replaceAll("\r\n", "\n"), size), expected);
        assert.doesNotMatch(JSON.stringify(parsed), /private|2026|larp_gpu/);
    }
    assert.equal(expected.afterFirstSample.counts.PSO_REMEMBERED, "35");
    assert.equal(expected.afterFirstSample.counts.PSO_ROOT, "1");
});

test("reject gaps, truncation, concatenation, losses and wrong sources", () => {
    const a = sample(1);
    for (const bad of ["", "no markers\n", sample(2), a + a, a + sample(3),
        a + sample(2, {}, "prepare"), a + "partial", a.slice(0, -2), a + "\0\n",
        a + "[logging: dropped 3 events while output was slow]\n",
        a.replace("INFO", "DEBUG"), a.replace("larp_gpu", "other"),
        a.replace("v1", "v2"), a.replace("trials", "trialsX"),
        a.replace("sample=1", "sample=01"), a.replace("phase=play", "phase=score"),
        a.replace("VODKA trials", "VODKA trial"),
        "z".repeat(1024 * 1024 + 1) + "\n" + a]) {
        assert.throws(() => read(bad), TrialError);
    }
});

test("each field is mandatory and cannot wrap or silently reset", () => {
    const a = sample(1);
    for (const name of names) {
        const field = name + "=0";
        for (const replacement of ["", "UNKNOWN=0", field + " " + field,
            name + "=-1", name + "=1e2", name + "=1.0", name + "=00", name + "=" + (1n << 64n)]) {
            assert.throws(() => read(a.replace(" " + field, " " + replacement)), TrialError);
        }
        assert.throws(() => read(sample(1, { [name]: 1 }) + sample(2)), TrialError);
    }
    assert.throws(() => read(a.replace(names[1] + "=", names[0] + "=")), TrialError);
});

test("bad data cannot expose an input value through a diagnostic", () => {
    for (const value of ["private text", "user-input", "a".repeat(1024)]) {
        const log = sample(1, { PAGING_ISSUED: value });
        assert.throws(() => read(log), error =>
            error instanceof TrialError && !error.message.includes(value));
    }
});

function next(n, values = {}, phase = "play") {
    return sample(n, values, phase).replace("trials v1", "trials v2").slice(0, -2) + " " +
        allNames.slice(names.length).map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v1 ignores only valid companion summaries for the same sample", () => {
    const prefix = "2026-01-01T00:00:05Z  INFO larp_gpu::trial_counts: ";
    const split = prefix + 'Split dispatch selection phase="play" sample=1 ' +
        "eligible=1 packed=1 parts=6 prefix=1 grouped=1 late=0\n";
    const clamp = prefix + "Indirect argument clamp selection phase=play sample=1 " +
        "checked=12 eligible=7 single=3\n";
    const old = sample(1) + sample(2);
    const both = sample(1) + split + "unrelated\n" + clamp + sample(2) + clamp.replace("sample=1", "sample=2");
    const expected = read(old);
    assert.equal(expected.format, "vodka-trials-v1");
    assert.deepEqual(read(both, 1), expected);
    assert.deepEqual(read(sample(1) + clamp), read(sample(1)));
    for (const text of [split + old, sample(1) + split + split, old + clamp, next(1) + split,
        sample(1) + split.replace("INFO", "WARN"), sample(1) + clamp.replace("play", "prepare"),
        sample(1) + split.replace("parts", "sensitive"), sample(1) + split.replace("late=0", "late=0 extra"),
        sample(1) + clamp.replace("single=3", "single=" + (1n << 64n))]) {
        assert.throws(() => read(text), TrialError);
    }
});

test("reject another target or quoted record even after valid data", () => {
    const exact = "INFO larp_gpu::trial_counts: ";
    const actual = "2026-12-29T15:03:12.462720Z  " + exact;
    const bare = s => s.slice(s.indexOf("INFO "));
    const companion = exact + 'Split dispatch selection phase="play" sample=1 ' +
        "eligible=1 packed=1 parts=2 prefix=0 grouped=1 late=0\n";
    for (const title of ["INFO other_larp_gpu::trial_counts: ", "WARN foreign: " + exact,
        "INFO mirror: " + exact, "ignored " + exact, actual + exact,
        "2026-12-29T15:03:12.462720Z  WARN foreign: " + exact]) {
        for (const log of [sample(1) + companion.replace(exact, title),
            sample(1) + bare(sample(2, { SLAB_SEARCH: 999 })).replace(exact, title),
            next(1) + bare(next(2, { SPLIT_GROUP_TWO: 999 })).replace(exact, title)]) {
            assert.throws(() => read(log, 7), TrialError);
        }
    }
    for (const title of [actual, exact, " " + exact]) {
        const log = bare(next(1, { SPLIT_GROUP_THREE: 37 })).replace(exact, title);
        assert.equal(read(log).cumulative.split.grouped, "37");
    }
});

test("v2 separates observation and execution across all fifteen switches", () => {
    const first = { CLAMP_CHECKED: 9, CLAMP_ELIGIBLE: 2, SPLIT_ELIGIBLE: 2 };
    const base = read(next(1, first));
    assert.equal(base.format, "vodka-trials-v2");
    assert.equal(base.cumulative.unseen.length, 13);
    assert.deepEqual(base.cumulative.observed, ["LARP_CLAMP_SINGLE", "LARP_SPLIT_COMMANDS"]);
    assert.deepEqual(base.cumulative.work, []);
    assert.deepEqual(base.cumulative.fallback, []);
    const later = read(next(1, first) + next(2, {
        ...first, SPLIT_SCALAR: 1, SPLIT_PACKED: 1, SPLIT_LATE_SIX: 1, PREBUILD_KEY_REUSED: 17,
    }), 3).afterFirstSample;
    assert.deepEqual(later.work, ["LARP_CLAMP_SINGLE", "LARP_SPLIT_COMMANDS", "LARP_RT_PREBUILD_MEMO"]);
    assert.deepEqual(later.fallback, ["LARP_SPLIT_COMMANDS"]);
    assert.deepEqual(later.observed, []);
    assert.equal(later.split.callsAvoided, "-2");
    const all = read(next(1, Object.fromEntries(allNames.map(k => [k, 1])))).cumulative;
    assert.equal(all.work.length, 15);
    assert.equal(new Set(all.work).size, 15);
    assert.deepEqual(all.unseen, []);
});

test("each split issue contributes one complete route to call totals", () => {
    for (const [i, key] of ["TWO", "THREE", "FOUR", "FIVE", "SIX"].entries()) {
        for (const hit of [false, true]) {
            const name = "SPLIT_" + (hit ? "GROUP_" : "LATE_") + key;
            const commands = hit ? [1, 1, 1, 2, 2] : [2, 3, 4, 5, 8];
            const writes = hit ? [1, 1, 1, 2, 2] : [3, 4, 5, 6, 7];
            const before = [5, 7, 9, 11, 13];
            const saved = hit ? [3, 5, 7, 7, 9] : [0, 0, 0, 0, -2];
            const compare = (row, n) => {
                assert.deepEqual(row.split, {
                    grouped: String(hit ? n : 0), fallback: String(hit ? 0 : n),
                    originalCalls: String(n * BigInt(before[i])),
                    indirectCalls: String(n * BigInt(commands[i])), rootWrites: String(n * BigInt(writes[i])),
                    callsAvoided: String(n * BigInt(saved[i])),
                });
            };
            const max = (1n << 64n) - 1n;
            const r = read(next(1, { [name]: max - 17n }) + next(2, { [name]: max }));
            compare(r.cumulative, max);
            compare(r.afterFirstSample, 17n);
        }
    }
    const prepared = read(next(1, { SPLIT_PACKED: 7, SPLIT_PARTS: 35, SPLIT_PREFIX: 7 })).cumulative;
    assert.equal(prepared.split.originalCalls, "0");
    assert.equal(prepared.split.callsAvoided, "0");
});

test("v2 rejects missing fields and mixed or reset runs", () => {
    assert.equal(allNames.length, 67);
    assert.equal(new Set(allNames).size, 67);
    assert.deepEqual(allNames.slice(0, names.length), names);
    for (const bad of [next(1) + sample(2), sample(1) + next(2),
        next(1) + next(2, {}, "prepare"), next(1) + next(3), next(1).replace("v2", "v3")]) {
        assert.throws(() => read(bad), TrialError);
    }
    for (const name of allNames) {
        const a = next(1);
        const key = " " + name + "=0";
        assert.throws(() => read(a.replace(key, "")), TrialError);
        assert.throws(() => read(a.replace(key, " " + name + "=00")), TrialError);
        assert.throws(() => read(a.replace(key, key + key)), TrialError);
        assert.throws(() => read(next(1, { [name]: 2 }) + next(2, { [name]: 1 })), TrialError);
    }
});

function memory(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v3 phase=" + phase + " sample=" + n + " ";
    return prefix + recordingNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v3 distinguishes new, reused and refused scratch from decoder work", () => {
    const log = memory(1, { SCRATCH_NEW_SMALL: 2, SCRATCH_NEW_FULL: 1, SCRATCH_SPARE_FULL: 1 }) +
        memory(2, { SCRATCH_NEW_SMALL: 3, SCRATCH_NEW_FULL: 2, SCRATCH_SPARE_FULL: 3,
            SCRATCH_SPARE_SMALL: 2, SCRATCH_FAILED_SMALL: 7, SCRATCH_FAILED_FULL: 5 });
    const result = read(log, 1);
    assert.equal(result.format, "vodka-trials-v3");
    assert.deepEqual(result.cumulative.work, []);
    assert.deepEqual(result.cumulative.fallback, []);
    assert.equal(result.cumulative.unseen.length, 15);
    assert.equal(result.cumulative.recording.scratch.newBytes, "9175040");
    assert.deepEqual(result.afterFirstSample.recording.scratch, {
        newBytes: "4456448", reusedBytes: "8912896", totalAcquiredBytes: "13369344",
        newFullChunks: "1", reusedFullChunks: "2", failedSmall: "7", failedFull: "5",
    });
    assert.equal(result.hardwareVerified, false);
    assert.equal(result.scored, false);
});

test("v3 counts observed placement, hints and capacity without inferring timing", () => {
    const result = read(memory(1, { RT_POOL_READY: 1, RT_ARGUMENT_ACTIVE_BYTES: 48 }, "prepare") +
        memory(2, {
            RT_INDEX_ROWS: 11, RT_POSITION_ROWS: 7,
            RT_ARGUMENT_ACTIVE_BYTES: 432, RT_ARGUMENT_EARLIER_BYTES: 384, RT_ARGUMENT_GROW_BYTES: 96,
            RT_GUIDE_READ: 7, RT_GUIDE_WRITE: 13, RT_GUIDE_MISS: 20, RT_GUIDE_UNUSED: 6,
            RT_GUIDE_EXTRA: 9, RT_GUIDE_REFUSED: 2,
            RT_POOL_READY: 4, RT_POOL_READY_BYTES: "9007199254740993", RT_POOL_SHORT: 19, RT_POOL_BYPASS: 2,
            SPLIT_GROUP_FOUR: 2,
        }, "prepare"));
    const later = result.afterFirstSample;
    assert.equal(result.phase, "prepare");
    assert.equal(later.indirectUploadBytes, "864");
    assert.equal(later.split.callsAvoided, "14");
    assert.deepEqual(later.recording.arguments, {
        earlierBytes: "384", activeBytes: "384", growthPolicyBytes: "96",
    });
    assert.deepEqual(later.recording.overflow, {
        recordedSlots: "20", skippedReads: "20", skippedWrites: "6", coveredOperations: "46",
        ordinaryOperations: "9", refusedReservations: "2",
    });
    assert.deepEqual(later.recording.cpu, {
        ready: "3", short: "19", bypassed: "2", coveredRequestBytes: "9007199254740993",
    });
});

test("v3 never mixes incomplete samples with older writers", () => {
    assert.equal(recordingNames.length, 86);
    assert.equal(new Set(recordingNames).size, 86);
    assert.deepEqual(recordingNames.slice(0, allNames.length), allNames);
    for (const legacy of [sample, next]) {
        assert.equal(Object.hasOwn(read(legacy(1)).cumulative, "recording"), false);
        assert.throws(() => read(legacy(1) + memory(2)), TrialError);
        assert.throws(() => read(memory(1) + legacy(2)), TrialError);
    }
    const max = (1n << 64n) - 1n;
    const fields = Object.fromEntries(recordingNames.map(name => [name, max]));
    const full = read(memory(1, fields)).cumulative.recording;
    assert.equal(full.scratch.totalAcquiredBytes, String(2n * max * (262144n + 4194304n)));
    assert.equal(full.overflow.coveredOperations, String(4n * max));
    for (const name of recordingNames) {
        const text = memory(1);
        const field = " " + name + "=0";
        assert.throws(() => read(text.replace(field, "")), TrialError);
        assert.throws(() => read(text.replace(field, field + field)), TrialError);
        assert.throws(() => read(memory(1, { [name]: max + 1n })), TrialError);
        assert.throws(() => read(memory(1, { [name]: 1 }) + memory(2)), TrialError);
    }
});

test("v3 notices planning and refusal before the first completed command", () => {
    const reuse = "LARP_RT_DECODE_REUSE";
    const dispatch = "LARP_RT_DECODE_DISPATCH";
    const plans = read(memory(1, { RT_POOL_SHORT: 4, RT_ARGUMENT_GROW_BYTES: 384 })).cumulative;
    assert.deepEqual(plans.observed, [reuse, dispatch]);
    assert.deepEqual(plans.work, []);
    assert.deepEqual(plans.fallback, []);
    for (const key of ["RT_POOL_READY", "RT_POOL_SHORT", "RT_POOL_READY_BYTES"]) {
        assert.deepEqual(read(memory(1, { [key]: 1 })).cumulative.observed, [reuse]);
    }
    for (const key of ["RT_GUIDE_EXTRA", "RT_GUIDE_REFUSED", "RT_POOL_BYPASS"]) {
        const failed = read(memory(1) + memory(2, { [key]: 1, RT_POOL_SHORT: 4 })).afterFirstSample;
        assert.deepEqual(failed.fallback, [reuse]);
        assert.deepEqual(failed.work, []);
        assert.deepEqual(failed.observed, []);
        assert.equal(failed.unseen.includes(reuse), false);
    }
    const partial = read(memory(1, { RT_GUIDE_REFUSED: 1, RT_GUIDE_READ: 3 })).cumulative;
    assert.deepEqual(partial.work, [reuse]);
    assert.deepEqual(partial.fallback, [reuse]);
    assert.deepEqual(partial.observed, []);
});

function transfer(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v4 phase=" + phase + " sample=" + n + " ";
    return prefix + transferNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\n";
}

const invalidCounts = ["SNAP_MISMATCH", "RETURN_MISMATCH", "SCAN_MISMATCH"];

test("v4 separates recorded work from original pages and checks", () => {
    const heap = "LARP_HEAP_SCATTER_GROUP";
    const first = { HEAP_CONTROL: 8, SNAP_CHECK: 1, RETURN_CHECK: 2, SCAN_OWNERS: 17, MERGE_CHECK: 3 };
    const base = read(transfer(1, first), 1);
    assert.equal(base.format, "vodka-trials-v4");
    assert.equal(base.scored, false);
    assert.equal(base.hardwareVerified, false);
    assert.deepEqual(base.cumulative.work, []);
    assert.deepEqual(base.cumulative.fallback, []);
    assert.deepEqual(base.cumulative.observed, [heap, "LARP_SNAPSHOT_RANGES",
        "LARP_SNAPSHOT_RETURN", "LARP_SNAPSHOT_SCAN", "LARP_SNAPSHOT_MERGE"]);
    const counts = {
        ...first, HEAP_PAGES: 2, HEAP_GROUPS: 86, HEAP_SAVED: 42, HEAP_INDEXED: 1, HEAP_SPLIT: 1,
        SNAP_LOCAL: 8, RETURN_JOIN: 4, RETURN_VIEW: 1, SCAN_PARTS: 13, SCAN_WAITS: 1,
        MERGE_LAZY: 5, MERGE_ALLOC: 3, MERGE_ACCEPT: 2, MERGE_STREAM_BYTES: 1122,
        MERGE_DECLINE: 3, RETURN_REBUILD: 1,
    };
    const report = read(transfer(1, first) + transfer(2, counts), 23).afterFirstSample;
    assert.deepEqual(report.work, base.cumulative.observed);
    assert.deepEqual(report.fallback, ["LARP_SNAPSHOT_RETURN", "LARP_SNAPSHOT_MERGE"]);
    assert.deepEqual(report.observed, []);
    assert.deepEqual(report.transfers, {
        groupsRecorded: "86", groupsAvoided: "42", indexedPages: "1", splitPages: "1", bandPages: "0",
        protectedWaits: "1", deferredPageRequests: "5", temporaryPageBytes: "196608",
        budgetRefusals: "3", streamedBytes: "1122",
    });
    assert.deepEqual(report.recording, read(memory(1)).cumulative.recording);
    assert.equal(Object.hasOwn(read(memory(1)).cumulative, "transfers"), false);
});

test("v4 never credits a refusal or an overlap wait as a faster path", () => {
    const cases = [
        ["HEAP_DECLINED", "LARP_HEAP_SCATTER_GROUP"],
        ["RETURN_REBUILD", "LARP_SNAPSHOT_RETURN"],
        ["MERGE_DECLINE", "LARP_SNAPSHOT_MERGE"],
    ];
    for (const [counter, key] of cases) {
        const totals = read(transfer(1, { [counter]: 3 })).cumulative;
        assert.deepEqual(totals.fallback, [key]);
        assert.deepEqual(totals.work, []);
        assert.deepEqual(totals.observed, []);
        assert.equal(totals.unseen.includes(key), false);
    }
    for (const key of ["SCAN_WAITS", "SCAN_OWNERS", "SCAN_CHECK"]) {
        const totals = read(transfer(1, { [key]: 1 })).cumulative;
        assert.deepEqual(totals.observed, ["LARP_SNAPSHOT_SCAN"]);
        assert.deepEqual(totals.work, []);
    }
    // The request and allocation can straddle the sample. Report each
    // directly, without inventing a negative saved-byte total.
    const result = read(transfer(1, { MERGE_LAZY: 1 }) +
        transfer(2, { MERGE_LAZY: 1, MERGE_ALLOC: 1 })).afterFirstSample;
    assert.equal(result.transfers.deferredPageRequests, "0");
    assert.equal(result.transfers.temporaryPageBytes, "65536");
});

test("any snapshot mismatch invalidates the entire input even after its last sample", () => {
    for (const counter of invalidCounts) {
        assert.throws(() => read(transfer(1, { [counter]: 1 })), TrialError);
        assert.throws(() => read(transfer(1) + transfer(2, { [counter]: 1 })), TrialError);
        assert.throws(() => read(routed(1, { [counter]: 1 })), TrialError);
        assert.throws(() => read(routed(1) + routed(2, { [counter]: 1 })), TrialError);
    }
    for (const message of [
        "missing snapshot comparison result", "CPU snapshot gap mismatch", "snapshot return group mismatch", "snapshot return span mismatch",
        "snapshot comparison order mismatch", "snapshot wait range mismatch", "snapshot merge budget mismatch", "snapshot merge prefix mismatch",
        "snapshot merge output mismatch", "snapshot merge store mismatch",
    ]) {
        for (const first of [sample, next, memory, transfer, routed]) {
            const error = "ERROR comparison: " + message + " private placeholder\r\n";
            assert.throws(() => read(first(1) + error, 1), x => x instanceof TrialError &&
                x.message === "Snapshot comparison failed.");
            assert.throws(() => read(error + first(1)), TrialError);
        }
    }
});

test("v4 validates every unsigned total and preserves older formats separately", () => {
    for (const legacy of [sample, next, memory]) {
        assert.throws(() => read(legacy(1) + transfer(2)), TrialError);
        assert.throws(() => read(transfer(1) + legacy(2)), TrialError);
    }
    const max = (1n << 64n) - 1n;
    const fields = Object.fromEntries(transferNames.map(name => [name, invalidCounts.includes(name) ? 0 : max]));
    const all = read(transfer(1, fields)).cumulative;
    assert.equal(all.transfers.temporaryPageBytes, String(max * 65536n));
    assert.equal(all.transfers.streamedBytes, String(max));
    assert.equal(all.transfers.groupsAvoided, String(max));
    assert.equal(all.work.length, 20);
    assert.deepEqual(all.unseen, []);
    const log = transfer(1);
    for (const name of transferNames) {
        const field = " " + name + "=0";
        assert.throws(() => read(log.replace(field, "")), TrialError);
        assert.throws(() => read(log.replace(field, field + field)), TrialError);
        assert.throws(() => read(transfer(1, { [name]: max + 1n })), TrialError);
        assert.throws(() => read(transfer(1, { [name]: 1 }) + transfer(2)), TrialError);
    }
});

function routed(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v5 phase=" + phase + " sample=" + n + " ";
    return prefix + routeNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\n";
}

test("v5 separates recorded dispatches from preparation and fallback", () => {
    const routes = [
        ["LARP_RT_INSTANCE_SEARCH",
            ["RT_LOOKUP_TWO", "RT_LOOKUP_THREE", "RT_LOOKUP_WIDE", "RT_LOOKUP_PIVOT", "RT_LOOKUP_PIVOT_PAIR"],
            ["RT_LOOKUP_REFUSED", "RT_LOOKUP_NO_KEY", "RT_LOOKUP_SHORT"],
            ["RT_LOOKUP_ORIGINAL", "RT_LOOKUP_EMPTY", "RT_LOOKUP_ENCODED_INPUTS"]],
        ["LARP_RT_INSTANCE_TABLE", ["RT_TABLE_FIRST", "RT_TABLE_SECOND"], ["RT_TABLE_MAP"],
            ["RT_TABLE_WALKS", "RT_TABLE_PAUSED", "RT_TABLE_RESUMED"]],
        ["LARP_COPY_SLAB_BINS", ["BIN_SHORTENED"], [], ["BIN_ORDINARY", "BIN_OMITTED_BYTES"]],
        ["LARP_COPY_SLAB_RETURN", ["SLOT_DIRECT", "SLOT_MOVED"], ["SLOT_SCAN"], []],
        ["LARP_SNAPSHOT_SCAN", ["SCAN_LINEAR"], ["SCAN_SORT"], ["SCAN_INPUT", "SCAN_OUTPUT", "SCAN_REFERENCE"]],
    ];
    for (const [key, ...sets] of routes) {
        for (const [index, group] of sets.entries()) {
            for (const name of group) {
                const totals = read(routed(1, { [name]: 7 }, "prepare"), 7).cumulative;
                assert.deepEqual(totals.work, index === 0 ? [key] : []);
                assert.deepEqual(totals.fallback, index === 1 ? [key] : []);
                assert.deepEqual(totals.observed, index === 2 ? [key] : []);
                assert.equal(totals.unseen.includes(key), false);
            }
        }
    }
});

test("v5 keeps routes separate even when samples split a command", () => {
    const begin = { RT_LOOKUP_PIVOT: 1, BIN_SHORTENED: 1, SCAN_INPUT: 17 };
    const end = {
        ...begin, RT_LOOKUP_ENCODED_INPUTS: 18, RT_LOOKUP_PIVOT_PAIR: 4, RT_LOOKUP_REFUSED: 3,
        RT_TABLE_WALKS: 2, RT_TABLE_FIRST: 12, RT_TABLE_SECOND: 7, RT_TABLE_MAP: 9,
        RT_TABLE_PAUSED: 5, RT_TABLE_RESUMED: 1, BIN_OMITTED_BYTES: 65536, SLOT_MOVED: 2,
        SLOT_DIRECT: 13, SLOT_SCAN: 1, SCAN_OUTPUT: 8, SCAN_LINEAR: 2, SCAN_SORT: 1,
        HEAP_GROUPS: 14, RT_POOL_READY: 11,
    };
    const report = read(routed(1, begin) + routed(2, end), 1);
    assert.equal(report.format, "vodka-trials-v5");
    assert.equal(report.scored, false);
    assert.equal(report.hardwareVerified, false);
    const delta = report.afterFirstSample;
    assert.deepEqual(delta.routes, {
        instances: {
            two: "0", three: "0", wide: "0", pivot: "0", pivotPair: "4",
            refused: "3", noKey: "0", short: "0", original: "0", empty: "0", encodedInputs: "18",
        },
        tables: { walks: "2", first: "12", second: "7", map: "9", paused: "5", resumed: "1" },
        buffers: { shortened: "0", ordinary: "0", omittedBytes: "65536", direct: "13", moved: "2", scanned: "1" },
        scan: { linear: "2", sorted: "1", input: "0", output: "8", reference: "0" },
    });
    assert.ok(delta.observed.includes("LARP_COPY_SLAB_BINS"));
    assert.ok(delta.work.includes("LARP_RT_INSTANCE_SEARCH"));
    assert.ok(delta.fallback.includes("LARP_RT_INSTANCE_SEARCH"));
    assert.equal(delta.recording.cpu.ready, "11");
    assert.equal(delta.transfers.groupsRecorded, "14");
    assert.equal(Object.hasOwn(read(transfer(1)).cumulative, "routes"), false);
});

test("v5 rejects mixed versions and broken cumulative counters", () => {
    for (const legacy of [sample, next, memory, transfer]) {
        assert.throws(() => read(legacy(1) + routed(2)), TrialError);
        assert.throws(() => read(routed(1) + legacy(2)), TrialError);
    }
    const max = (1n << 64n) - 1n;
    const fields = Object.fromEntries(routeNames.map(name => [name, invalidCounts.includes(name) ? 0 : max]));
    const all = read(routed(1, fields)).cumulative;
    assert.equal(all.work.length, 24);
    assert.deepEqual(all.unseen, []);
    for (const group of Object.values(all.routes)) {
        for (const count of Object.values(group)) assert.equal(count, String(max));
    }
    const log = routed(1);
    for (const name of routeNames) {
        const field = " " + name + "=0";
        assert.throws(() => read(log.replace(field, "")), TrialError);
        assert.throws(() => read(log.replace(field, field + field)), TrialError);
        assert.throws(() => read(log.replace(field, field + "1")), TrialError);
        assert.throws(() => read(routed(1, { [name]: max + 1n })), TrialError);
        assert.throws(() => read(routed(1, { [name]: 1 }) + routed(2)), TrialError);
    }
});

test("a bad constant upload window invalidates the complete diagnostic", () => {
    const error = "ERROR promoted constant upload window mismatch private placeholder\r\n";
    for (const first of [sample, next, memory, transfer, routed]) {
        for (const log of [error + first(1), first(1) + error, first(1) + error + first(2)]) {
            assert.throws(() => read(log, 1), e => e instanceof TrialError &&
                e.message === "Constant upload comparison failed.");
        }
    }
    assert.equal(read(routed(1) + "INFO promoted constant upload window checked\n").samples, 1);
});

function submission(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v6 phase=" + phase + " sample=" + n + " ";
    return prefix + submissionNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\n";
}

const rejectedBoundaries = ["CUT_MISMATCH", "CUT_ORDER", "CUT_DEPENDENCY", "CUT_UNMATCHED"];

test("v6 separates proposals from actual adjacent sends and paired commands", () => {
    const start = {
        TRI_INPUTS: 128, TRI_ORIGINAL: 1, CUT_SELECTED: 1, CUT_CHECK: 2,
        CUT_REPORT: 4, CUT_SENT_BASE: 3, CUT_REJECTED: 1, CUT_WAIT: 8,
    };
    const end = {
        ...start, CUT_SENT_EXTRA: 1, TRI_PAIR: 7, TRI_SHARED: 3, TRI_PAIRS: 17,
        TRI_GROUPS_AVOIDED: 4, CUT_SKIPPED: 2, TRI_REFUSED: 1, CUT_TAIL: 1,
        HEAP_SAVED: 4, RT_LOOKUP_PIVOT: 171, RT_POOL_READY: 9,
    };
    const first = read(submission(1, start), 1).cumulative;
    assert.deepEqual(first.work, []);
    assert.deepEqual(first.observed, ["LARP_RT_TRIANGLE_COPIES", "LARP_SEND_AS_PREPARED_SEARCH"]);
    assert.equal(first.submissions.boundaries.extraPlanned, "1");
    assert.equal(first.submissions.boundaries.extraSent, "0");
    const report = read(submission(1, start) + submission(2, end), 7);
    assert.equal(report.format, "vodka-trials-v6");
    assert.equal(report.scored, false);
    assert.equal(report.hardwareVerified, false);
    const delta = report.afterFirstSample;
    for (const key of ["LARP_RT_TRIANGLE_COPIES", "LARP_SEND_AS_PREPARED_SEARCH"]) {
        assert.ok(delta.work.includes(key) && delta.fallback.includes(key));
    }
    assert.equal(delta.submissions.boundaries.extraSent, "1");
    assert.equal(delta.submissions.boundaries.extraPlanned, "0");
    assert.equal(delta.submissions.boundaries.skipped, "2");
    assert.deepEqual(delta.submissions.triangles, {
        pairs: "7", shared: "3", refused: "1", generic: "0", original: "0",
        inputs: "0", packedPairs: "17", groupsAvoided: "4",
    });
    assert.equal(delta.routes.instances.pivot, "171");
    assert.equal(delta.transfers.groupsAvoided, "4");
    assert.equal(delta.recording.cpu.ready, "9");
    assert.equal(Object.hasOwn(read(routed(1)).cumulative, "submissions"), false);
});

test("v6 refuses submission errors even outside the last sample", () => {
    const intro = " WARN larp_gpu::host::sendprep: send as prepared (LARP_SEND_AS_PREPARED=1) ";
    for (const key of [...rejectedBoundaries, ...invalidCounts]) {
        assert.throws(() => read(submission(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(submission(1) + submission(2, { [key]: 1 })), TrialError);
    }
    for (const issue of [
        "submission boundary mismatch: using the original groups", "order_violations: group 2",
        "refresh summary mismatch: using the original dependencies",
        "sent_with_unsent_dependency: group 1", "unmatched=3", "order_violations=100",
        "unmatched: report list order or count changed", "unmatched: prepared list count differs from the report",
        "sent_with_unsent_dependency=1",
    ]) {
        const error = intro + issue + "\r\n";
        for (const line of [error + submission(1), routed(1) + error, submission(1) + error,
            submission(1) + error + submission(2)]) {
            assert.throws(() => read(line, 1), e => e instanceof TrialError && e.message === "Submission check failed.");
        }
    }
    const stats = " INFO larp_gpu::host::sendprep::regions: refresh summaries since startup checked=21 ";
    const tail = " flat=10 indexed=6 examined=713 built=1\r\n";
    for (const count of ["mismatch=7", "mismatch=0 mismatch=1", "mismatch=-1", "mismatch=", "", "mismatch=0x1"]) {
        const line = stats + count + tail;
        for (const log of [line + submission(1), submission(1) + line, submission(1) + line + submission(2)]) {
            assert.throws(() => read(log, 1), e => e instanceof TrialError && e.message === "Submission check failed.");
        }
    }
    assert.equal(read(submission(1) + stats + "mismatch=0" + tail, 1).samples, 1);
    const refresh = " INFO larp_gpu::host::refresh_search: card refresh searches since startup checked=7 ";
    for (const count of ["mismatch=1", "mismatch=0 mismatch=1", "mismatch=-1", "mismatch=", "", "mismatch=0x1"]) {
        const line = refresh + count + " resumed=2 avoided=82 narrowed=3 selected_rows=4\r\n";
        for (const log of [line + submission(1), submission(1) + line, submission(1) + line + submission(2)]) {
            assert.throws(() => read(log, 5), e => e instanceof TrialError && e.message === "Submission check failed.");
        }
    }
    assert.equal(read(submission(1) + refresh + "mismatch=0 narrowed=7\n", 1).samples, 1);
    assert.throws(() => read(submission(1) + "ERROR card refresh search mismatch\n", 1), TrialError);
    assert.throws(() => read(submission(1) + intro + "refresh summary mism", 1), TrialError);
    const store = " DEBUG larp_hle::modules::dstorage::store: dstorage store (on): " +
        "BCPack and plain zlib requests served 1 (0.5 MB), 0.17 GB; checked 11, different ";
    for (const issue of [" WARN dstorage store: a stored result differs from its decode",
        store + "1", store + "123", store + "0x1", store + "-1", store + ""]) {
        const row = issue + "\r\n";
        for (const log of [row + submission(1), submission(1) + row, submission(1) + row + submission(2)]) {
            assert.throws(() => read(log, 7), e => e instanceof TrialError && e.message === "Stored data comparison failed.");
        }
    }
    assert.equal(read(submission(1) + store + "0\r\n", 1).samples, 1);
    const ok = intro + "unmatched=0 order_violations=0 sent_with_unsent_dependency=0\n";
    assert.equal(read(submission(1) + ok, 1).samples, 1);
    assert.throws(() => read(submission(1) + "ERROR promoted constant upload window mismatch\n"), TrialError);
    assert.throws(() => read(submission(1) + "ERROR snapshot wait range mismatch\n"), TrialError);
});

test("v6 accepts every valid unsigned field and rejects resets and mixed versions", () => {
    for (const old of [sample, next, memory, transfer, routed]) {
        assert.throws(() => read(old(1) + submission(2)), TrialError);
        assert.throws(() => read(submission(1) + old(2)), TrialError);
    }
    const max = (1n << 64n) - 1n;
    const errors = [...invalidCounts, ...rejectedBoundaries];
    const fields = Object.fromEntries(submissionNames.map(key => [key, errors.includes(key) ? 0 : max]));
    const all = read(submission(1, fields, "prepare")).cumulative;
    assert.equal(all.work.length, 26);
    assert.deepEqual(all.unseen, []);
    assert.equal(all.submissions.triangles.pairs, String(max));
    assert.equal(all.submissions.boundaries.skipped, String(max));
    assert.equal(submissionNames.length, 169);
    const log = submission(1);
    for (const name of submissionNames) {
        const item = " " + name + "=0";
        assert.throws(() => read(log.replace(item, "")), TrialError);
        assert.throws(() => read(log.replace(item, item + item)), TrialError);
        assert.throws(() => read(log.replace(item, item + "1")), TrialError);
        assert.throws(() => read(submission(1, { [name]: max + 1n })), TrialError);
        assert.throws(() => read(submission(1, { [name]: 1 }) + submission(2)), TrialError);
    }
});

function detail(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v7 phase=" + phase + " sample=" + n + " ";
    return prefix + detailNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

const rejectedDetails = [...invalidCounts, ...rejectedBoundaries, "REFRESH_MISMATCH"];

test("v7 separates actual packed calls from empty calls and reuse", () => {
    const earlier = { PACK_REUSED: 55, PACK_ORIGINAL: 5, PACK_EMPTY: 17, PACK_INPUTS: 207 };
    const first = read(detail(1, earlier)).cumulative;
    assert.deepEqual(first.work, []);
    assert.deepEqual(first.observed, ["LARP_RT_PACKED_READS"]);
    assert.equal(Object.hasOwn(read(submission(1)).cumulative, "details"), false);
    for (const [field, route] of [["PACK_WORDS", "words"], ["PACK_BLOCKS", "blocks"], ["PACK_REFUSED", "refused"]]) {
        const next = { ...earlier, [field]: 7, PACK_INPUTS: 550, PACK_REUSED: 56 };
        const report = read(detail(1, earlier) + detail(2, next), 13);
        assert.equal(report.format, "vodka-trials-v7");
        assert.equal(report.scored, false);
        assert.equal(report.hardwareVerified, false);
        const change = report.afterFirstSample;
        assert.equal(change.details.packed[route], "7");
        assert.equal(change.details.packed.inputs, "343");
        assert.equal(change.details.packed.reused, "1");
        assert.ok(change[route === "refused" ? "fallback" : "work"].includes("LARP_RT_PACKED_READS"));
        assert.deepEqual(change[route === "refused" ? "work" : "fallback"], []);
    }
});

test("v7 keeps proposed refresh windows out of live work", () => {
    const one = { REFRESH_CHECK: 90, REFRESH_TRY_RESUME: 8, REFRESH_TRY_NARROW: 12,
        REFRESH_TRY_AVOID: 191, REFRESH_TRY_ROWS: 26 };
    const first = read(detail(1, one)).cumulative;
    assert.deepEqual(first.work, []);
    assert.deepEqual(first.observed, ["LARP_CARD_REFRESH_SEARCH"]);
    const two = { ...one, REFRESH_RESUMED: 3, REFRESH_NARROWED: 9, REFRESH_AVOIDED: 11, REFRESH_ROWS: 17 };
    const result = read(detail(1, one) + detail(2, two)).afterFirstSample;
    assert.deepEqual(result.work, ["LARP_CARD_REFRESH_SEARCH"]);
    assert.deepEqual(result.details.refresh, {
        resumed: "3", narrowed: "9", avoided: "11", selected: "17", checked: "0", mismatch: "0",
        proposedResume: "0", proposedNarrow: "0", proposedAvoided: "0", proposedRows: "0",
    });
    for (const key of rejectedDetails) {
        assert.throws(() => read(detail(1, { [key]: 1n })), TrialError);
        assert.throws(() => read(detail(1, one) + detail(2, { ...two, [key]: 1n })), TrialError);
    }
    for (const text of ["card refresh search mismatch", "card refresh searches since startup mismatch=1",
        "WARN DXR scratch range mismatch, using the original span",
        "WARN DXR destination order mismatch, using the original resources",
        "WARN DXR build order mismatch, using the original waits"]) {
        for (const log of [text + "\r\n" + detail(1), detail(1) + text + "\n" + detail(2), detail(1) + text + "\n"]) {
            assert.throws(() => read(log, 1), TrialError);
        }
    }
});

test("v7 keeps existing file groups unique across retries and allocation reuse", () => {
    const stats = {
        BLOB_FRESH: 8, BLOB_BUSY: 2, BLOB_REUSED_BYTES: 192, RECORD_STARTED: 4,
        RECORD_INIT_BYTES: 205, RECORD_WARM_BYTES: 304, RECORD_MOVED_BYTES: 900,
    };
    const observed = read(detail(1, stats)).cumulative;
    assert.deepEqual(observed.work, []);
    assert.deepEqual(observed.observed, ["LARP_PIPELINE_BLOB_READ", "LARP_INFLATE_REUSE"]);
    const report = read(detail(1, {
        ...stats, BLOB_BORROW_BYTES: 200, BLOB_RECYCLED: 1, BLOB_EMPTY: 9, BLOB_LOCKS: 3,
        BLOB_BYPASS: 7, BLOB_UNALIGNED: 2, INFLATE_INSERT: 7, RECORD_MOVED: 4, RECORD_RETRY: 2,
        TRI_PAIR: 3, RT_LOOKUP_PIVOT: 2, SCRATCH_NEW_FULL: 11,
    })).cumulative;
    for (const group of ["LARP_PIPELINE_BLOB_READ", "LARP_INFLATE_REUSE"]) {
        assert.equal(report.work.filter(key => key === group).length, 1);
        assert.equal(report.fallback.filter(key => key === group).length, 1);
        assert.equal(report.observed.includes(group), false);
    }
    assert.deepEqual(report.details.files, {
        recycled: "1", empty: "9", locks: "3", bypassed: "7", reusedBytes: "192", fresh: "8", busy: "2",
    });
    assert.deepEqual(report.details.records, {
        moved: "4", retry: "2", started: "4", initializedBytes: "205", warmBytes: "304", movedBytes: "900",
    });
    assert.equal(report.submissions.triangles.pairs, "3");
    assert.equal(report.routes.instances.pivot, "2");
    assert.equal(report.recording.scratch.newFullChunks, "11");
});

test("v7 validates all counters and never merges older records", () => {
    assert.equal(detailNames.length, 199);
    assert.equal(new Set(detailNames).size, detailNames.length);
    assert.deepEqual(detailNames.slice(0, submissionNames.length), submissionNames);
    for (const old of [sample, next, memory, transfer, routed, submission]) {
        assert.throws(() => read(old(1) + detail(2)), TrialError);
        assert.throws(() => read(detail(1) + old(2)), TrialError);
    }
    const limit = (1n << 64n) - 1n;
    const fields = Object.fromEntries(detailNames.map(k => [k, rejectedDetails.includes(k) ? 0 : limit]));
    const all = read(detail(1, fields, "prepare")).cumulative;
    assert.equal(all.work.length, 28);
    assert.equal(new Set(all.work).size, 28);
    assert.deepEqual(all.unseen, []);
    const log = detail(1);
    for (const name of detailNames) {
        const token = " " + name + "=0";
        for (const bad of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(log.replace(token, bad)), TrialError);
        }
        assert.throws(() => read(detail(1, { [name]: limit + 1n })), TrialError);
        assert.throws(() => read(detail(1, { [name]: 1 }) + detail(2)), TrialError);
    }
});

function build(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v8 phase=" + phase + " sample=" + n + " ";
    return prefix + buildNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

const badBuilds = ["ORDER_MISMATCH", "TARGET_MISMATCH", "SPAN_MISMATCH"];
const rejectedBuilds = [...rejectedDetails, ...badBuilds];

test("v8 keeps check decisions and original searches out of build shortcuts", () => {
    const key = "LARP_RT_BUILD_ORDER";
    const check = { ORDER_CHECK: 400, TARGET_CHECK: 8, SPAN_CHECK: 255 };
    const report = read(build(1, check), 1).cumulative;
    assert.deepEqual(report.work, []);
    assert.deepEqual(report.observed, [key]);
    assert.deepEqual(report.fallback, []);
    assert.equal(report.buildOrder.waits.checked, "400");
    assert.equal(report.buildOrder.targets.checked, "8");
    assert.equal(report.buildOrder.ranges.checked, "255");
    for (const field of ["SPAN_SEARCH", "SPAN_STOP", "SPAN_SMALL"]) {
        const fallback = read(build(1, { [field]: 1 })).cumulative;
        assert.deepEqual(fallback.fallback, [key]);
        assert.deepEqual(fallback.work, []);
    }
    for (const field of ["ORDER_INLINE", "ORDER_RUNS", "TARGET_DEFERRED", "SPAN_ORDERED", "SPAN_SAME", "SPAN_NEXT", "SPAN_BACK"]) {
        const active = read(build(1, { [field]: 1 })).cumulative;
        assert.deepEqual(active.work, [key]);
        assert.deepEqual(active.observed, []);
        assert.deepEqual(active.fallback, []);
    }
    assert.equal(read(detail(1)).cumulative.buildOrder, undefined);
});

test("v8 keeps live build routes unique and subtracts the first diagnostic snapshot", () => {
    const start = { ORDER_RUNS: 15, SPAN_SAME: 3, TARGET_DEFERRED: 10, PACK_BLOCKS: 2 };
    const end = {
        ORDER_RUNS: 42, SPAN_SAME: 9, TARGET_DEFERRED: 75, PACK_BLOCKS: 4,
        ORDER_TREES: 11, ORDER_BARRIERS: 8, TARGET_SKIPPED: 9, TARGET_SELECTED: 40,
        TARGET_OVERFLOW: 1, SPAN_ORDERED: 27, SPAN_NEXT: 12, SPAN_BACK: 17,
        SPAN_SEARCH: 3, SPAN_STOP: 2, SPAN_SMALL: 4,
    };
    const result = read(build(1, start) + build(2, end), 37);
    assert.equal(result.format, "vodka-trials-v8");
    assert.equal(result.scored, false);
    assert.equal(result.hardwareVerified, false);
    const delta = result.afterFirstSample;
    assert.deepEqual(delta.work, ["LARP_RT_PACKED_READS", "LARP_RT_BUILD_ORDER"]);
    assert.deepEqual(delta.fallback, ["LARP_RT_BUILD_ORDER"]);
    assert.equal(delta.details.packed.blocks, "2");
    assert.deepEqual(delta.buildOrder.waits, {
        inline: "0", runs: "27", barriers: "8", treeRows: "11", checked: "0", mismatch: "0",
    });
    assert.deepEqual(delta.buildOrder.targets, {
        deferred: "65", skipped: "9", selected: "40", overflow: "1", checked: "0", mismatch: "0",
    });
    assert.deepEqual(delta.buildOrder.ranges, {
        ordered: "27", repeated: "6", forward: "12", backward: "17", searched: "3",
        afterMisses: "2", short: "4", checked: "0", mismatch: "0",
    });
});

test("v8 rejects all build disagreements even without a warning or before a later sample", () => {
    for (const field of rejectedBuilds) {
        assert.throws(() => read(build(1, { [field]: 1 })), TrialError);
        assert.throws(() => read(build(1) + build(2, { [field]: 1 })), TrialError);
    }
    for (const warning of [
        "DXR build order mismatch, using the original waits",
        "DXR destination order mismatch, using the original resources",
        "DXR scratch range mismatch, using the original span",
    ]) {
        for (const log of [warning + "\n" + build(1), build(1) + warning + "\r\n" + build(2), build(1) + warning + "\n"]) {
            assert.throws(() => read(log, 7), TrialError);
        }
    }
});

test("v8 requires all build fields with integer totals and a single schema", () => {
    const log = build(1);
    assert.equal(buildNames.length, 220);
    assert.equal(new Set(buildNames).size, 220);
    assert.throws(() => read(detail(1) + build(2)), TrialError);
    assert.throws(() => read(log + detail(2)), TrialError);
    assert.deepEqual(read(log).cumulative.work, []);
    for (const name of buildNames) {
        const token = " " + name + "=0";
        for (const bad of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(log.replace(token, bad)), TrialError);
        }
        assert.throws(() => read(build(1, { [name]: 1n << 64n })), TrialError);
        assert.throws(() => read(build(1, { [name]: 1 }) + build(2)), TrialError);
    }
});

function blocks(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v9 phase=" + phase + " sample=" + n + " ";
    return prefix + blockNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v9 distinguishes tiled, linear and four-vertex dispatches from generic copies", () => {
    const key = "LARP_RT_TRIANGLE_COPIES";
    for (const [name, field] of [["TRI_TILES", "tiles"], ["TRI_QUADS", "quads"], ["TRI_LINEAR", "linear"]]) {
        const result = read(blocks(1, { [name]: 4 }), 3);
        assert.equal(result.format, "vodka-trials-v9");
        assert.equal(result.scored, false);
        assert.equal(result.hardwareVerified, false);
        assert.deepEqual(result.cumulative.work, [key]);
        assert.deepEqual(result.cumulative.fallback, []);
        assert.equal(result.cumulative.triangleBlocks[field], "4");
    }
    const seen = read(blocks(1, { TRI_EDGES: 5, TRI_BLOCKS: 17 })).cumulative;
    assert.deepEqual(seen.work, []);
    assert.deepEqual(seen.observed, [key]);
    assert.equal(read(build(1)).cumulative.triangleBlocks, undefined);
});

test("v9 reports a single triangle switch for mixed choices and keeps earlier diagnostics", () => {
    const early = { TRI_QUADS: 4, TRI_EDGES: 7, TRI_TILES: 2, TRI_PAIR: 3, TRI_BLOCKS: 782 };
    const later = {
        TRI_QUADS: 17, TRI_EDGES: 14, TRI_TILES: 5, TRI_PAIR: 7, TRI_BLOCKS: 1949, TRI_LINEAR: 18,
        TRI_GENERIC: 12, TRI_REFUSED: 6, TRI_GROUPS_AVOIDED: 33, SPAN_CHECK: 1,
    };
    const delta = read(blocks(1, early) + blocks(2, later), 11).afterFirstSample;
    assert.deepEqual(delta.work, ["LARP_RT_TRIANGLE_COPIES"]);
    assert.deepEqual(delta.fallback, ["LARP_RT_TRIANGLE_COPIES"]);
    assert.deepEqual(delta.observed, ["LARP_RT_BUILD_ORDER"]);
    assert.deepEqual(delta.triangleBlocks, { quads: "13", tiles: "3", linear: "18", blocks: "1167", edges: "7" });
    assert.equal(delta.submissions.triangles.pairs, "4");
    assert.equal(delta.submissions.triangles.groupsAvoided, "33");
    assert.equal(delta.buildOrder.ranges.checked, "1");
});

test("v9 rejects missing triangle counters, invalid values, mixed versions and previous failures", () => {
    const text = blocks(1);
    assert.equal(blockNames.length, 225);
    assert.equal(new Set(blockNames).size, 225);
    assert.throws(() => read(text + build(2)), TrialError);
    assert.throws(() => read(build(1) + blocks(2)), TrialError);
    for (const key of rejectedBuilds) assert.throws(() => read(blocks(1, { [key]: 1 })), TrialError);
    for (const key of blockNames) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(text.replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(blocks(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(blocks(1, { [key]: 1 }) + blocks(2)), TrialError);
    }
});

function positions(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v10 phase=" + phase + " sample=" + n + " ";
    return prefix + positionNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v10 separates position reuse, original calls, paired work and compile fallback", () => {
    const key = "LARP_RT_POSITION_READS";
    const state = read(positions(1, { POS_REUSED: 15, POS_ORIGINAL: 5, POS_INPUTS: 2 }), 7);
    assert.equal(state.format, "vodka-trials-v10");
    assert.equal(state.scored, false);
    assert.equal(state.hardwareVerified, false);
    assert.deepEqual(state.cumulative.observed, [key]);
    assert.deepEqual(state.cumulative.work, []);
    assert.deepEqual(state.cumulative.fallback, []);
    assert.deepEqual(read(positions(1, { POS_REFUSED: 1 })).cumulative.fallback, [key]);
    assert.deepEqual(read(positions(1, { POS_STRIPED: 1 })).cumulative.work, [key]);
    assert.equal(read(blocks(1)).cumulative.positionReads, undefined);
});

test("v10 subtracts position work without dropping earlier evidence or combining shaders", () => {
    const first = { TRI_TILES: 27, POS_REUSED: 11, POS_ADJACENT: 7, POS_INPUTS: 100, POS_PAIRS: 39, POS_WIDE: 18 };
    const second = {
        ...first, TRI_TILES: 31, POS_REUSED: 12, POS_ADJACENT: 12, POS_INPUTS: 195, POS_PAIRS: 81,
        POS_WIDE: 48, ORDER_RUNS: 3,
    };
    const delta = read(positions(1, first) + positions(2, second), 17).afterFirstSample;
    assert.deepEqual(delta.work, ["LARP_RT_TRIANGLE_COPIES", "LARP_RT_BUILD_ORDER", "LARP_RT_POSITION_READS"]);
    assert.deepEqual(delta.positionReads, {
        adjacent: "5", striped: "0", refused: "0", original: "0",
        inputs: "95", reused: "1", pairs: "42", wide: "30",
    });
    assert.equal(delta.triangleBlocks.tiles, "4");
    assert.equal(delta.buildOrder.waits.runs, "3");
});

test("v10 requires a complete single schema with monotone unsigned counts and no check failure", () => {
    const line = positions(1);
    assert.equal(positionNames.length, 233);
    assert.equal(new Set(positionNames).size, 233);
    assert.throws(() => read(line + blocks(2)), TrialError);
    assert.throws(() => read(blocks(1) + positions(2)), TrialError);
    for (const key of rejectedBuilds) assert.throws(() => read(positions(1, { [key]: 1 })), TrialError);
    for (const key of positionNames) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(line.replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(positions(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(positions(1, { [key]: 1 }) + positions(2)), TrialError);
    }
});

function direct(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v11 phase=play sample=" + n + " ";
    return prefix + directNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v11 distinguishes direct slice placement from disabled support and fresh slabs", () => {
    const group = "LARP_DIRECT_SLAB_FIT";
    const r = read(direct(1, { DS_NEW: 3, DS_ORIGINAL: 24 }));
    assert.equal(r.format, "vodka-trials-v11");
    assert.equal(r.hardwareVerified, false);
    assert.equal(r.scored, false);
    assert.deepEqual(r.cumulative.work, []);
    assert.deepEqual(r.cumulative.observed, [group]);
    for (const key of ["DS_INDEX", "DS_JOIN", "DS_HINT", "DS_COMPACT", "DS_SMALL"]) {
        const data = read(direct(1, { [key]: 1 })).cumulative;
        assert.deepEqual(data.work, [group]);
        assert.equal(data.directSlabs[key.slice(3).toLowerCase()], "1");
    }
    for (const key of ["DS_DISABLED", "DS_FAILED"]) {
        assert.deepEqual(read(direct(1, { [key]: 1 })).cumulative.fallback, [group]);
    }
    assert.equal(read(positions(1)).cumulative.directSlabs, undefined);
});

test("v11 reports deltas for joined and cached slices and retains earlier program evidence", () => {
    const first = { DS_NEW: 5, DS_COMPACT: 24, DS_JOINED: 1, DS_CACHED: 8, POS_STRIPED: 9 };
    const second = {
        DS_NEW: 7, DS_COMPACT: 49, DS_JOINED: 4, DS_CACHED: 14, DS_FAILED: 1, POS_STRIPED: 12, TRI_TILES: 2,
    };
    const delta = read(direct(1, first) + direct(2, second), 3).afterFirstSample;
    assert.deepEqual(delta.directSlabs, {
        index: "0", join: "0", hint: "0", compact: "25", small: "0", disabled: "0",
        failed: "1", original: "0", joined: "3", cached: "6", new: "2",
    });
    assert.equal(delta.positionReads.striped, "3");
    assert.equal(delta.triangleBlocks.tiles, "2");
    assert.deepEqual(delta.fallback, ["LARP_DIRECT_SLAB_FIT"]);
});

test("v11 rejects incompatible samples and incomplete or decreasing allocator evidence", () => {
    const first = direct(1);
    assert.equal(directNames.length, 244);
    assert.equal(new Set(directNames).size, 244);
    assert.throws(() => read(first + positions(2)), TrialError);
    assert.throws(() => read(positions(1) + direct(2)), TrialError);
    for (const key of rejectedBuilds) assert.throws(() => read(direct(1, { [key]: 1 })), TrialError);
    for (const key of directNames) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(first.replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(direct(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(direct(1, { [key]: 1 }) + direct(2)), TrialError);
    }
});

function barriers(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v12 phase=play sample=" + n + " ";
    return prefix + barrierNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v12 distinguishes texture and snapshot work from prefix observations and capacity refusals", () => {
    const group = "LARP_BARRIER_SEARCH";
    const r = read(barriers(1, { BS_CHECK: 4, BS_PREFIX: 13, BS_SOURCE: 7, BS_TABLE: 1 }));
    assert.equal(r.format, "vodka-trials-v12");
    assert.equal(r.hardwareVerified, false);
    assert.equal(r.scored, false);
    assert.deepEqual(r.cumulative.work, []);
    assert.deepEqual(r.cumulative.observed, [group]);
    for (const key of ["BS_TEXTURE", "BS_SNAPSHOT", "BS_COMBINED"]) {
        const data = read(barriers(1, { [key]: 2 })).cumulative;
        assert.deepEqual(data.work, [group]);
        assert.equal(data.barrierSearch[key.slice(3).toLowerCase()], "2");
    }
    const fallback = read(barriers(1, { BS_FALLBACK: 1 })).cumulative;
    assert.deepEqual(fallback.work, []);
    assert.deepEqual(fallback.fallback, [group]);
});

test("v12 retains earlier observations and separates cumulative and interval barrier totals", () => {
    const base = { BS_COMBINED: 8, DS_CACHED: 13, POS_ADJACENT: 7, BS_PREFIX: 9007199254740993n, BS_CHECK: 2 };
    const report = read(barriers(1, base) + barriers(2, { ...base,
        BS_COMBINED: 10, BS_TABLE: 6, BS_SOURCE: 9, BS_PREFIX: 9007199254741000n, BS_SINGLE: 1, BS_CHECK: 4,
    }));
    assert.equal(report.cumulative.directSlabs.cached, "13");
    assert.equal(report.cumulative.positionReads.adjacent, "7");
    assert.deepEqual(report.afterFirstSample.barrierSearch, {
        texture: "0", snapshot: "0", combined: "2", fallback: "0", checked: "2", mismatch: "0",
        prefix: "7", table: "6", single: "1", source: "9",
    });
    assert.equal(read(direct(1)).cumulative.barrierSearch, undefined);
    assert.equal(read(direct(1)).format, "vodka-trials-v11");
});

test("v12 rejects any barrier discrepancy and missing mixed duplicate or regressing fields", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH"]) {
        assert.throws(() => read(barriers(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(barriers(1) + barriers(2, { [key]: 1 })), TrialError);
    }
    for (const line of [direct(1) + barriers(2), barriers(1) + direct(2)]) {
        assert.throws(() => read(line), TrialError);
    }
    for (const key of barrierNames.slice(directNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(barriers(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(barriers(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(barriers(1, { [key]: 1 }) + barriers(2)), TrialError);
    }
});

function scatter(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v13 phase=play sample=" + n + " ";
    return prefix + scatterNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v13 distinguishes real snapshot repairs from ordinary or already aligned batches", () => {
    const group = "LARP_SNAPSHOT_SCATTER";
    const r = read(scatter(1, { SS_ORIGINAL: 4, SS_CLEAN: 13, SS_SLOTS: 77, SS_RUNS: 17 }));
    assert.equal(r.format, "vodka-trials-v13");
    assert.equal(r.hardwareVerified, false);
    assert.equal(r.scored, false);
    assert.deepEqual(r.cumulative.work, []);
    assert.deepEqual(r.cumulative.observed, [group]);
    for (const key of ["SS_VECTOR", "SS_PAIR", "SS_QUAD", "SS_BALANCED", "SS_TRIMMED", "SS_MIXED"]) {
        const data = read(scatter(1, { [key]: 2 })).cumulative;
        assert.deepEqual(data.work, [group]);
        assert.equal(data.snapshotScatter[key.slice(3).toLowerCase()], "2");
    }
    const fallback = read(scatter(1, { SS_FALLBACK: 1 })).cumulative;
    assert.deepEqual(fallback.work, []);
    assert.deepEqual(fallback.fallback, [group]);
});

test("v13 keeps exact byte deltas and the prior barrier and placement readings", () => {
    const base = { SS_MIXED: 8, DS_JOINED: 13, BS_CHECK: 7, SS_BYTES: 9007199254740993n, SS_SLOTS: 128 };
    const report = read(scatter(1, base) + scatter(2, { ...base,
        SS_MIXED: 10, SS_RUNS: 2, SS_COPIES: 4, SS_BYTES: 9007199254741000n, SS_SLOTS: 192,
    }));
    assert.equal(report.cumulative.directSlabs.joined, "13");
    assert.equal(report.cumulative.barrierSearch.checked, "7");
    assert.deepEqual(report.afterFirstSample.snapshotScatter, {
        vector: "0", pair: "0", quad: "0", balanced: "0", trimmed: "0", mixed: "2", fallback: "0",
        original: "0", clean: "0", runs: "2", slots: "64", copies: "4", bytes: "7",
    });
    assert.equal(read(barriers(1)).cumulative.snapshotScatter, undefined);
    assert.equal(read(barriers(1)).format, "vodka-trials-v12");
});

test("v13 rejects earlier discrepancies and mixed missing or decreasing repair data", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH"]) {
        assert.throws(() => read(scatter(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(scatter(1) + scatter(2, { [key]: 1 })), TrialError);
    }
    for (const line of [barriers(1) + scatter(2), scatter(1) + barriers(2)]) {
        assert.throws(() => read(line), TrialError);
    }
    for (const key of scatterNames.slice(barrierNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(scatter(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(scatter(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(scatter(1, { [key]: 1 }) + scatter(2)), TrialError);
    }
});

function workers(n, values = {}, phase = "play") {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v14 phase=" + phase + " sample=" + n + " ";
    return prefix + workerNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v14 preserves worker activity and independent first-use observations", () => {
    const r = read(workers(1, { QUEUE_WEIGHTS: 9, TURN_ORIGINAL: 3 }));
    assert.equal(r.format, "vodka-trials-v14");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    assert.deepEqual(r.cumulative.work, []);
    assert.deepEqual(r.cumulative.observed, ["LARP_THIN_LARGEST_FIRST", "LARP_PSO_BIND_HANDOFF"]);
    assert.equal(r.cumulative.unseen.includes("LARP_CBV_SCRATCH_REUSE"), true);
    const high = (1n << 64n) - 1n;
    const a = { QUEUE_WEIGHTS: high - 3n, TURN_SPREAD: 9, CBV_LOCAL: 1, SS_MIXED: 2 };
    const p = read(workers(1, a) + workers(2, {
        ...a, QUEUE_WEIGHTS: high, QUEUE_BACK: 1, QUEUE_STOP: 2, QUEUE_LOOKUP: 6, CBV_REUSED: 5,
        CBV_INDEX: 2, TURN_RELEASE: 1, TURN_WIDE: 5, SS_MIXED: 8,
    }));
    const d = p.afterFirstSample;
    assert.equal(p.cumulative.queue.weights, String(high));
    assert.deepEqual(d.queue, { sort: "0", rank: "0", lookup: "6", stop: "2", front: "0", back: "1", weights: "3" });
    assert.deepEqual(d.constants, {
        local: "0", checked: "0", repeat: "0", window: "0", index: "2", recent: "0", reused: "5", legacy: "0", mismatch: "0",
    });
    assert.deepEqual(d.lockTurns, { handoff: "0", wide: "5", spread: "0", original: "0", release: "1" });
    assert.equal(d.snapshotScatter.mixed, "6");
    assert.deepEqual(d.work.slice(-3), ["LARP_THIN_LARGEST_FIRST", "LARP_CBV_SCRATCH_REUSE", "LARP_PSO_BIND_HANDOFF"]);
    assert.equal(read(scatter(1)).cumulative.queue, undefined);
    assert.equal(read(scatter(1)).format, "vodka-trials-v13");
});

test("v14 rejects mismatch evidence, malformed counters and mixed formats", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH"]) {
        assert.throws(() => read(workers(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(workers(1) + workers(2, { [key]: 1 })), TrialError);
    }
    const error = "promoted constant upload window mismatch\n";
    for (const raw of [error + workers(1), workers(1) + error, scatter(1) + workers(2), workers(1) + scatter(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of workerNames.slice(scatterNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(workers(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(workers(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(workers(1, { [key]: 1 }) + workers(2)), TrialError);
    }
});

function pieces(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v15 phase=play sample=" + n + " ";
    return prefix + chunkNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v15 tracks compact table work separately from wide fallback and bytes", () => {
    const path = "LARP_SNAPSHOT_SCATTER";
    const high = (1n << 64n) - 1n;
    const first = { SS_CHUNK_ENTRIES: high - 66n, SS_PREVIOUS_GROUPS: 32, TURN_SPREAD: 2 };
    const r = read(pieces(1, first) + pieces(2, {
        ...first, SS_CHUNKS: 1, SS_CHUNK_ENTRIES: high, SS_PREVIOUS_GROUPS: 64,
        SS_CHUNK_SLOTS: 64, SS_CHUNK_GROUPS: 17, SS_FALLBACK: 3, SS_MIXED: 2, SS_BYTES: 30, TURN_SPREAD: 7,
    }));
    assert.equal(r.format, "vodka-trials-v15");
    assert.equal(r.hardwareVerified, false);
    assert.equal(r.scored, false);
    const d = r.afterFirstSample;
    assert.equal(d.work.filter(k => k === path).length, 1);
    assert.deepEqual(d.fallback, [path]);
    assert.deepEqual(d.chunkTables, {
        batches: "1", slots: "64", entries: "66", groups: "17", previousGroups: "32",
        tableBytes: "528", previousTableBytes: "1024",
    });
    assert.equal(d.snapshotScatter.mixed, "2");
    assert.equal(d.snapshotScatter.bytes, "30");
    assert.equal(d.lockTurns.spread, "5");
    assert.equal(r.cumulative.chunkTables.tableBytes, String(high * 8n));
    assert.deepEqual(read(pieces(1, { SS_CHUNK_GROUPS: 8 })).cumulative.observed, [path]);
    assert.deepEqual(read(pieces(1, { SS_CHUNKS: 1 })).cumulative.work, [path]);
    assert.equal(read(workers(1)).cumulative.chunkTables, undefined);
});

test("v15 refuses incomplete, inconsistent or mixed counter records", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH"]) {
        assert.throws(() => read(pieces(1) + pieces(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [pieces(1) + workers(2), workers(1) + pieces(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of chunkNames.slice(workerNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(pieces(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(pieces(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(pieces(1, { [key]: 1 }) + pieces(2)), TrialError);
    }
});

function transients(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v16 phase=play sample=" + n + " ";
    return prefix + transientNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v16 separates shared samples, real drains and pool misses from work", () => {
    const key = "LARP_RT_TRANSIENT_POOL";
    const before = { RTP_SHARED: 2, RTP_MISS: 9, RTP_MISS_BYTES: 9007199254740995n, RTP_REFUSED: 1 };
    const after = {
        ...before, RTP_LOCAL: 123, RTP_SHARED: 4, RTP_MISS: 10, RTP_MISS_BYTES: 9007199254806531n,
        RTP_REFUSED: 6, RTP_EMPTY: 13, RTP_DRAIN: 1, RTP_FIT: 7, RTP_LOAN: 3, RTP_ELIGIBLE: 5, RTP_EXTRA_BYTES: 4, RTP_RESERVED: 1, RTP_YIELD: 2,
    };
    const r = read(transients(1, before) + transients(2, after));
    assert.equal(r.format, "vodka-trials-v16");
    assert.equal(r.hardwareVerified, false);
    assert.equal(r.scored, false);
    assert.deepEqual(r.afterFirstSample.work, [key]);
    assert.deepEqual(r.afterFirstSample.transients, {
        local: "123", shared: "2", skipped: "13", drains: "1", fits: "7", misses: "1",
        missBytes: "65536", refused: "5", eligible: "5", loans: "3", extraBytes: "4", reserved: "1", yielded: "2",
    });
    assert.deepEqual(read(transients(1, before)).cumulative.observed, [key]);
    assert.equal(r.cumulative.transients.missBytes, String(after.RTP_MISS_BYTES));
    for (const name of ["RTP_EMPTY", "RTP_LOCAL", "RTP_LOAN"]) {
        assert.deepEqual(read(transients(1, { [name]: 1 })).cumulative.work, [key]);
    }
    assert.equal(read(pieces(1)).cumulative.transients, undefined);
});

test("v16 refuses incomplete, inconsistent or mixed counter records", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH"]) {
        assert.throws(() => read(transients(1) + transients(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [transients(1) + pieces(2), pieces(1) + transients(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of transientNames.slice(chunkNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(transients(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(transients(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(transients(1, { [key]: 1 }) + transients(2)), TrialError);
    }
});

test("v16 retains disqualifying texture observations across all samples", () => {
    const one = { DETAIL_SAMPLES: 1, DETAIL_CHOICES: 51 };
    const two = { DETAIL_SAMPLES: 2, DETAIL_CHOICES: 52 };
    const pair = extra => read(transients(1, { ...one, ...extra }) + transients(2, { ...two, ...extra }));
    assert.deepEqual(pair({}).textureDetail, {
        status: "no-reduction-observed", choicesBetweenSamples: "1", finalGuardVerified: false,
    });
    assert.equal(pair({ DETAIL_INVALID: 1 }).textureDetail.status, "ineligible");
    assert.equal(pair({ DETAIL_COARSER: 1, DETAIL_INVALID: 1 }).textureDetail.status, "coarser");
    assert.equal(read(transients(1, one)).textureDetail.status, "coverage");
    assert.equal(read(transients(1, one) + transients(2, two).replace("DETAIL_CHOICES=52", "DETAIL_CHOICES=51")).textureDetail.status, "coverage");
    assert.equal(read(transients(1, one) + transients(2, one)).textureDetail.status, "coverage");
    assert.equal(read(pieces(1)).textureDetail, undefined);
    assert.equal(read(transients(1).replace("phase=play", "phase=prepare")).textureDetail, undefined);
});

function bufferHeaps(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v17 phase=play sample=" + n + " ";
    return prefix + heapNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v17 distinguishes heap placement and refill work from reference walks", () => {
    const key = "LARP_BUFFER_HEAP_SEARCH";
    const first = { BH_LINEAR: 9007199254740995n, BH_VISITS: 5, DETAIL_SAMPLES: 1, DETAIL_CHOICES: 90 };
    const result = read(bufferHeaps(1, first) + bufferHeaps(2, {
        ...first, BH_BOUND: 3, BH_PREFIX: 4, BH_VISITS: 10, BH_LINEAR: first.BH_LINEAR + 35n,
        BH_REFILL: 1, BH_REFILL_LINEAR: 17, DETAIL_CHOICES: 91, DETAIL_SAMPLES: 2, RTP_FIT: 1,
    }));
    assert.equal(result.format, "vodka-trials-v17");
    assert.equal(result.scored, false);
    assert.equal(result.hardwareVerified, false);
    assert.equal(result.textureDetail.status, "no-reduction-observed");
    const d = result.afterFirstSample;
    assert.deepEqual(d.work, [key]);
    assert.equal(d.transients.fits, "1");
    assert.deepEqual(d.bufferHeaps, {
        bounded: "3", seeks: "4", visits: "5", linear: "35", refills: "1", refillLinear: "17", mismatch: "0",
    });
    assert.deepEqual(read(bufferHeaps(1, first)).cumulative.observed, [key]);
    assert.equal(result.cumulative.bufferHeaps.linear, String(first.BH_LINEAR + 35n));
    for (const mark of ["BH_BOUND", "BH_PREFIX", "BH_REFILL"]) {
        assert.deepEqual(read(bufferHeaps(1, { [mark]: 1 })).cumulative.work, [key]);
    }
    assert.equal(read(transients(1)).cumulative.bufferHeaps, undefined);
});

test("v17 refuses incomplete, inconsistent or mixed counter records", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH"]) {
        assert.throws(() => read(bufferHeaps(1) + bufferHeaps(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [bufferHeaps(1) + transients(2), transients(1) + bufferHeaps(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of heapNames.slice(transientNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(bufferHeaps(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(bufferHeaps(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(bufferHeaps(1, { [key]: 1 }) + bufferHeaps(2)), TrialError);
    }
});

function peers(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v18 phase=play sample=" + n + " ";
    return prefix + peerNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v18 counts a late peer only after the destination was written", () => {
    const key = "LARP_INFLATE_PEERS";
    const first = { ZLIB_WATCH: 5, ZLIB_READ: 2, ZLIB_DECODE: 1, ZLIB_BYTES: 9007199254740995n };
    const result = read(peers(1, first) + peers(2, {
        ...first, ZLIB_WATCH: 13, ZLIB_READ: 4, ZLIB_DECODE: 3, ZLIB_SPARE: 3, ZLIB_FRESH: 1,
        ZLIB_BUSY: 1, ZLIB_READY: 2, ZLIB_DONE: 1, ZLIB_BYTES: first.ZLIB_BYTES + 83n, BH_BOUND: 1,
    }));
    assert.equal(result.format, "vodka-trials-v18");
    assert.equal(result.scored, false);
    assert.equal(result.hardwareVerified, false);
    const d = result.afterFirstSample;
    assert.ok(d.work.includes(key));
    assert.deepEqual(d.fallback, [key]);
    assert.equal(d.bufferHeaps.bounded, "1");
    assert.deepEqual(d.peers, {
        watched: "8", beforeRead: "2", beforeDecode: "2", fresh: "1", spare: "3", busy: "1",
        ready: "2", completed: "1", prefixBytes: "83", failed: "0",
    });
    assert.deepEqual(read(peers(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(peers(1, { ZLIB_READY: 1 })).cumulative.work, []);
    assert.equal(result.cumulative.peers.prefixBytes, String(first.ZLIB_BYTES + 83n));
    assert.equal(read(bufferHeaps(1)).cumulative.peers, undefined);
});

test("v18 refuses incomplete, inconsistent or mixed counter records", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(peers(1) + peers(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [peers(1) + bufferHeaps(2), bufferHeaps(1) + peers(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of peerNames.slice(heapNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(peers(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(peers(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(peers(1, { [key]: 1 }) + peers(2)), TrialError);
    }
});

function layouts(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v19 phase=play sample=" + n + " ";
    return prefix + layoutNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v19 separates scratch reuse, repacking and matching layout publications", () => {
    const key = "LARP_ROOT_LOOKUP";
    const first = { LAYOUT_LOOKUP: 9007199254740995n, LAYOUT_CREATE: 4, LAYOUT_BUFFERS: 9 };
    const result = read(layouts(1, first) + layouts(2, {
        LAYOUT_LOOKUP: first.LAYOUT_LOOKUP + 22n, LAYOUT_BUFFERS: 46, LAYOUT_PARAMS: 15,
        LAYOUT_SAMPLERS: 8, LAYOUT_REPACK: 3, LAYOUT_QUIET: 4, LAYOUT_PROBE: 3, LAYOUT_BUSY: 1,
        LAYOUT_PEER: 1, LAYOUT_CREATE: 10, ZLIB_DONE: 3,
    }));
    assert.equal(result.format, "vodka-trials-v19");
    assert.equal(result.scored, false);
    assert.equal(result.hardwareVerified, false);
    const d = result.afterFirstSample;
    assert.ok(d.work.includes(key));
    assert.deepEqual(d.fallback, [key]);
    assert.equal(d.peers.completed, "3");
    assert.deepEqual(d.layouts, {
        queries: "22", nonempty: "37", parameters: "15", samplers: "8", repacked: "3",
        quiet: "4", probes: "3", busy: "1", matched: "1", creates: "6",
    });
    assert.deepEqual(read(layouts(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(layouts(1, { LAYOUT_QUIET: 4, LAYOUT_PROBE: 1 })).cumulative.work, []);
    assert.equal(result.cumulative.layouts.queries, String(first.LAYOUT_LOOKUP + 22n));
    assert.equal(read(peers(1)).cumulative.layouts, undefined);
});

test("v19 refuses incomplete, inconsistent or mixed counter records", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(layouts(1) + layouts(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [layouts(1) + peers(2), peers(1) + layouts(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of layoutNames.slice(peerNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(layouts(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(layouts(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(layouts(1, { [key]: 1 }) + layouts(2)), TrialError);
    }
});

function textureInfo(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v20 phase=play sample=" + n + " ";
    return prefix + textureInfoNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v20 distinguishes worker hits, driver queries, replacements and full clears", () => {
    const key = "LARP_TEXTURE_INFO_REUSE";
    const first = { TX_QUERY: 9007199254740995n, TX_SHARED: 13, TX_DRIVER: 4, TX_CLEAR: 1 };
    const result = read(textureInfo(1, first) + textureInfo(2, {
        TX_QUERY: first.TX_QUERY + 37n, TX_LOCAL: 9, TX_SHARED: 31, TX_DRIVER: 14,
        TX_INVALID: 1, TX_CLEAR: 1, TX_STORE: 2, TX_REPLACE: 6, TX_RACE: 1, TX_BYPASS: 4,
        LAYOUT_CREATE: 22,
    }));
    assert.equal(result.format, "vodka-trials-v20");
    assert.equal(result.scored, false);
    assert.equal(result.hardwareVerified, false);
    const d = result.afterFirstSample;
    assert.ok(d.work.includes(key));
    assert.deepEqual(d.fallback, [key]);
    assert.equal(d.layouts.creates, "22");
    assert.deepEqual(d.textureInfo, {
        queries: "37", local: "9", shared: "18", driver: "10", invalid: "1", clears: "0",
        inserted: "2", replaced: "6", raced: "1", bypassed: "4",
    });
    assert.deepEqual(read(textureInfo(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(textureInfo(1, { TX_SHARED: 1, TX_CLEAR: 1 })).cumulative.work, []);
    assert.equal(result.cumulative.textureInfo.queries, String(first.TX_QUERY + 37n));
    assert.equal(read(layouts(1)).cumulative.textureInfo, undefined);
});

test("v20 refuses incomplete, inconsistent or mixed counter records", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(textureInfo(1) + textureInfo(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [textureInfo(1) + layouts(2), layouts(1) + textureInfo(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of textureInfoNames.slice(layoutNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(textureInfo(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(textureInfo(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(textureInfo(1, { [key]: 1 }) + textureInfo(2)), TrialError);
    }
});

function budgetReads(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v21 phase=play sample=" + n + " ";
    return prefix + budgetReadNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v21 separates allocator statistics from page reads and preserves refresh observations", () => {
    const key = "LARP_TEXTURE_BUDGET_READS";
    const first = { TB_TOTAL_FULL: 9007199254740995n, TB_PAGE_FULL: 19 };
    const result = read(budgetReads(1, first) + budgetReads(2, {
        TB_TOTAL_FAST: 37, TB_TOTAL_FULL: first.TB_TOTAL_FULL + 5n, TB_TOTAL_DUE: 5,
        TB_PAGE_FAST: 16, TB_PAGE_FULL: 22, TB_PAGE_DUE: 2, TX_REPLACE: 1,
    }));
    assert.equal(result.format, "vodka-trials-v21");
    assert.equal(result.scored, false);
    assert.equal(result.hardwareVerified, false);
    const d = result.afterFirstSample;
    assert.ok(d.work.includes(key));
    assert.deepEqual(d.fallback, []);
    assert.equal(d.textureInfo.replaced, "1");
    assert.deepEqual(d.budgetReads, {
        totalsFast: "37", totalsFull: "5", totalsDue: "5",
        pagesFast: "16", pagesFull: "3", pagesDue: "2",
    });
    assert.deepEqual(read(budgetReads(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(budgetReads(1, { TB_PAGE_DUE: 1 })).cumulative.work, []);
    assert.equal(result.cumulative.budgetReads.totalsFull, String(first.TB_TOTAL_FULL + 5n));
    assert.equal(read(textureInfo(1)).cumulative.budgetReads, undefined);
});

test("v21 refuses incomplete, inconsistent or mixed counter records", () => {
    for (const key of [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(budgetReads(1) + budgetReads(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [budgetReads(1) + textureInfo(2), textureInfo(1) + budgetReads(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of budgetReadNames.slice(textureInfoNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(budgetReads(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(budgetReads(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(budgetReads(1, { [key]: 1 }) + budgetReads(2)), TrialError);
    }
});

function compactLookup(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v22 phase=play sample=" + n + " ";
    return prefix + compactNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v22 distinguishes compaction lookup routes from reference comparisons", () => {
    const key = "LARP_COMPACT_LOOKUP";
    const first = { CR_ORIGINAL: 9007199254740995n, CR_LINEAR: 10, CR_PROBES: 55 };
    const result = read(compactLookup(1, first) + compactLookup(2, {
        ...first, CR_ORIGINAL: first.CR_ORIGINAL + 510n, CR_INDEXED: 11, CR_REPEATED: 3,
        CR_CHECKED: 14, CR_PROBES: 61, TB_PAGE_FAST: 7,
    }));
    assert.equal(result.format, "vodka-trials-v22");
    assert.equal(result.scored, false);
    assert.equal(result.hardwareVerified, false);
    const d = result.afterFirstSample;
    assert.ok(d.work.includes(key));
    assert.deepEqual(d.fallback, []);
    assert.equal(d.budgetReads.pagesFast, "7");
    assert.deepEqual(d.compactLookup, {
        indexed: "11", repeated: "3", linear: "0", checked: "14",
        probes: "6", original: "510", mismatch: "0",
    });
    assert.deepEqual(read(compactLookup(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(compactLookup(1, { CR_CHECKED: 1 })).cumulative.work, []);
    assert.equal(result.cumulative.compactLookup.original, String(first.CR_ORIGINAL + 510n));
    assert.equal(read(budgetReads(1)).cumulative.compactLookup, undefined);
});

test("v22 rejects any rank mismatch and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(compactLookup(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(compactLookup(1) + compactLookup(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [compactLookup(1) + budgetReads(2), budgetReads(1) + compactLookup(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of compactNames.slice(budgetReadNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(compactLookup(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(compactLookup(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(compactLookup(1, { [key]: 1 }) + compactLookup(2)), TrialError);
    }
});

function mipSample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v23 phase=play sample=" + n + " ";
    return prefix + footprintNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v23 separates mip query misses, checks and both reuse paths", () => {
    const key = "LARP_MIP_FOOTPRINTS";
    const first = { FP_DRIVER: 9007199254740995n, FP_BYPASS: 9 };
    const r = read(mipSample(1, first) + mipSample(2, {
        FP_DRIVER: first.FP_DRIVER + 4n, FP_BYPASS: 11, FP_EXACT: 3, FP_LAYER: 15,
        FP_CHECKED: 18, FP_READ: 5, FP_UPLOAD: 13, CR_INDEXED: 1,
    }));
    assert.equal(r.format, "vodka-trials-v23");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    const d = r.afterFirstSample;
    assert.ok(d.work.includes(key));
    assert.deepEqual(d.fallback, []);
    assert.equal(d.compactLookup.indexed, "1");
    assert.deepEqual(d.mipFootprints, {
        exact: "3", layers: "15", misses: "4", bypass: "2", checked: "18",
        uploads: "13", readbacks: "5", mismatch: "0",
    });
    assert.deepEqual(read(mipSample(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(mipSample(1, { FP_CHECKED: 1 })).cumulative.work, []);
    assert.equal(r.cumulative.mipFootprints.misses, String(first.FP_DRIVER + 4n));
    assert.equal(read(compactLookup(1)).cumulative.mipFootprints, undefined);
});

test("v23 rejects any mip footprint mismatch and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(mipSample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(mipSample(1) + mipSample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [mipSample(1) + compactLookup(2), compactLookup(1) + mipSample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of footprintNames.slice(compactNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(mipSample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(mipSample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(mipSample(1, { [key]: 1 }) + mipSample(2)), TrialError);
    }
});

function recordSample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v24 phase=play sample=" + n + " ";
    return prefix + recordNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v24 reports retained record work separately from footprint queries", () => {
    const key = "LARP_MIP_RECORDS";
    const first = { MR_BYTES: 9007199254740995n, MR_FULL: 3 };
    const r = read(recordSample(1, first) + recordSample(2, {
        MR_BYTES: first.MR_BYTES + 176n, MR_DENSE: 6, MR_LISTED: 2, MR_FULL: 5,
        MR_REUSE: 4, MR_ADVANCE: 9, MR_BANDS: 28, MR_SKIPPED: 102, FP_EXACT: 4,
    }));
    assert.equal(r.format, "vodka-trials-v24");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    const d = r.afterFirstSample;
    assert.ok(d.work.includes(key));
    assert.deepEqual(d.fallback, []);
    assert.equal(d.mipFootprints.exact, "4");
    assert.deepEqual(d.mipRecords, {
        dense: "6", listed: "2", reused: "4", advanced: "9", bands: "28",
        full: "2", savedBytes: "176", skipped: "102", mismatch: "0",
    });
    assert.deepEqual(read(recordSample(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(recordSample(1, { MR_SKIPPED: 1 })).cumulative.work, []);
    assert.equal(r.cumulative.mipRecords.savedBytes, String(first.MR_BYTES + 176n));
    assert.equal(read(mipSample(1)).cumulative.mipRecords, undefined);
});

test("v24 rejects a readback record mismatch and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "MR_MISMATCH", "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(recordSample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(recordSample(1) + recordSample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [recordSample(1) + mipSample(2), mipSample(1) + recordSample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of recordNames.slice(footprintNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(recordSample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(recordSample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(recordSample(1, { [key]: 1 }) + recordSample(2)), TrialError);
    }
});

function commandSample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v25 phase=play sample=" + n + " ";
    return prefix + commandNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v25 separates command reuse from texture group shape", () => {
    const key = "LARP_DETILE_GROUP";
    const first = { DW_WORDS: 9007199254740995n, DW_FULL: 3 };
    const r = read(commandSample(1, first) + commandSample(2, {
        DW_WORDS: first.DW_WORDS + 71n, DW_SAME: 2, DW_PARTIAL: 1, DW_FULL: 4,
        TILED_UPLOADS: 1, TILED_ROW_FALLBACK: 2,
    }));
    assert.equal(r.format, "vodka-trials-v25");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    const d = r.afterFirstSample;
    assert.deepEqual(d.work, [key]);
    assert.deepEqual(d.fallback, [key]);
    assert.deepEqual(d.detileWrites, {
        skipped: "2", partial: "1", full: "1", savedWords: "71", mismatch: "0",
    });
    assert.deepEqual(read(commandSample(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(commandSample(1, { DW_WORDS: 1 })).cumulative.work, []);
    assert.equal(r.cumulative.detileWrites.savedWords, String(first.DW_WORDS + 71n));
    assert.equal(read(recordSample(1)).cumulative.detileWrites, undefined);
    assert.deepEqual(read(recordSample(1, { TILED_UPLOADS: 1 })).cumulative.work, [key]);
});

test("v25 rejects a broken constant replay and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "DW_MISMATCH", "MR_MISMATCH", "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(commandSample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(commandSample(1) + commandSample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [commandSample(1) + recordSample(2), recordSample(1) + commandSample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of commandNames.slice(recordNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(commandSample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(commandSample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(commandSample(1, { [key]: 1 }) + commandSample(2)), TrialError);
    }
});

function holdSample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v26 phase=play sample=" + n + " ";
    return prefix + holdNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v26 distinguishes upload owners from avoided references and descriptor calls", () => {
    const key = "LARP_UPLOAD_HOLDS";
    const first = { UH_FIRST: 9007199254740997n, UH_INLINE: 3 };
    const r = read(holdSample(1, first) + holdSample(2, {
        UH_FIRST: first.UH_FIRST + 7n, UH_SOURCE: 2, UH_SCRATCH: 8, UH_INLINE: 14,
        UH_MOVE: 3, UH_QUERIES: 5, DW_PARTIAL: 2,
    }));
    assert.equal(r.format, "vodka-trials-v26");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    const d = r.afterFirstSample;
    assert.ok(d.work.includes(key));
    assert.equal(d.detileWrites.partial, "2");
    assert.deepEqual(d.fallback, []);
    assert.deepEqual(d.uploadHolds, {
        skippedSources: "2", skippedOutputs: "8", transfers: "3", avoidedQueries: "5",
        first: "7", inline: "11", mismatch: "0",
    });
    assert.deepEqual(read(holdSample(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(holdSample(1, { UH_INLINE: 2 })).cumulative.work, []);
    assert.equal(r.cumulative.uploadHolds.first, String(first.UH_FIRST + 7n));
    assert.equal(read(commandSample(1)).cumulative.uploadHolds, undefined);
});

test("v26 rejects an upload owner mismatch and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "UH_MISMATCH", "DW_MISMATCH", "MR_MISMATCH", "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(holdSample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(holdSample(1) + holdSample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [holdSample(1) + commandSample(2), commandSample(1) + holdSample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of holdNames.slice(commandNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(holdSample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(holdSample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(holdSample(1, { [key]: 1 }) + holdSample(2)), TrialError);
    }
});

function recoverySample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v27 phase=play sample=" + n + " ";
    return prefix + recoveryNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v27 counts a recovered destination separately from a retained candidate", () => {
    const key = "LARP_INFLATE_PEERS";
    const first = { ZLIB_FAILURE_PROBE: 9007199254740997n, ZLIB_RESUME: 8 };
    const r = read(recoverySample(1, first) + recoverySample(2, {
        ZLIB_FAILURE_PROBE: first.ZLIB_FAILURE_PROBE + 7n, ZLIB_RESUME: 10, ZLIB_DEFER: 5,
        ZLIB_PIN: 3, ZLIB_DONE: 7, ZLIB_RECOVERED: 2, ZLIB_BUSY: 1,
    }));
    assert.equal(r.format, "vodka-trials-v27");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    const d = r.afterFirstSample;
    assert.deepEqual(d.work, [key]);
    assert.deepEqual(d.fallback, [key]);
    assert.deepEqual(d.decodeRecovery, {
        completed: "2", delayed: "5", available: "2", allocationFailures: "7", retained: "3",
    });
    assert.deepEqual(read(recoverySample(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(recoverySample(1, { ZLIB_PIN: 1 })).cumulative.work, []);
    assert.equal(r.cumulative.decodeRecovery.allocationFailures, String(first.ZLIB_FAILURE_PROBE + 7n));
    assert.equal(read(holdSample(1)).cumulative.decodeRecovery, undefined);
});

test("v27 rejects failed writes and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "UH_MISMATCH", "DW_MISMATCH", "MR_MISMATCH", "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(recoverySample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(recoverySample(1) + recoverySample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [recoverySample(1) + holdSample(2), holdSample(1) + recoverySample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of recoveryNames.slice(holdNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(recoverySample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(recoverySample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(recoverySample(1, { [key]: 1 }) + recoverySample(2)), TrialError);
    }
});

function loanSample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v28 phase=play sample=" + n + " ";
    return prefix + loanNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v28 separates transferred capacity from posts and misses", () => {
    const key = "LARP_INFLATE_REUSE";
    const first = { SP_BYTES: 9007199254740997n, SP_POST: 8 };
    const r = read(loanSample(1, first) + loanSample(2, {
        SP_BYTES: first.SP_BYTES + 131072n, SP_POST: 10, SP_CHECK: 5,
        SP_TAKE: 1, SP_BUSY: 4, SP_LARGE: 2,
    }));
    assert.equal(r.format, "vodka-trials-v28");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    const d = r.afterFirstSample;
    assert.deepEqual(d.work, [key]);
    assert.deepEqual(d.fallback, [key]);
    assert.deepEqual(d.spareTransfers, {
        taken: "1", oversized: "2", busy: "4", posts: "2", checked: "5", bytes: "131072",
    });
    assert.deepEqual(read(loanSample(1, first)).cumulative.observed, [key]);
    assert.deepEqual(read(loanSample(1, { SP_CHECK: 1 })).cumulative.work, []);
    assert.equal(r.cumulative.spareTransfers.bytes, String(first.SP_BYTES + 131072n));
    assert.equal(read(recoverySample(1)).cumulative.spareTransfers, undefined);
});

test("v28 rejects failed writes and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "UH_MISMATCH", "DW_MISMATCH", "MR_MISMATCH", "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(loanSample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(loanSample(1) + loanSample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [loanSample(1) + recoverySample(2), recoverySample(1) + loanSample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of loanNames.slice(recoveryNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(loanSample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(loanSample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(loanSample(1, { [key]: 1 }) + loanSample(2)), TrialError);
    }
});

function bindingSample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v29 phase=play sample=" + n + " ";
    return prefix + bindingNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v29 distinguishes two bits first seen together from a direct hold or upgrade", () => {
    const key = "LARP_PSO_HOLD_REUSE";
    const first = { PH_DUAL: 9007199254740997n, PH_ROOT: 12 };
    const r = read(bindingSample(1, first) + bindingSample(2, {
        PH_DUAL: first.PH_DUAL + 7n, PH_ROOT: 15, PH_DIRECT: 5, PH_UPGRADE: 1, PH_FRESH: 2,
    }));
    assert.equal(r.format, "vodka-trials-v29");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    const d = r.afterFirstSample;
    assert.deepEqual(d.work, [key]);
    assert.deepEqual(d.fallback, []);
    assert.deepEqual(d.pipelineRecords, {
        paired: "7", fresh: "2", upgraded: "1", roots: "3", direct: "5", mismatch: "0",
    });
    assert.deepEqual(read(bindingSample(1, { PH_DIRECT: 1, PH_ROOT: 2 })).cumulative.observed, [key]);
    assert.deepEqual(read(bindingSample(1, { PH_FRESH: 1 })).cumulative.work, []);
    assert.equal(r.cumulative.pipelineRecords.paired, String(first.PH_DUAL + 7n));
    assert.equal(read(loanSample(1)).cumulative.pipelineRecords, undefined);
});

test("v29 rejects failed writes and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "PH_MISMATCH", "UH_MISMATCH", "DW_MISMATCH", "MR_MISMATCH", "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(bindingSample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(bindingSample(1) + bindingSample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [bindingSample(1) + loanSample(2), loanSample(1) + bindingSample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of bindingNames.slice(loanNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(bindingSample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(bindingSample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(bindingSample(1, { [key]: 1 }) + bindingSample(2)), TrialError);
    }
});

function maskSample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v30 phase=play sample=" + n + " ";
    return prefix + maskNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v30 separates proposed heap misses from actual search skips", () => {
    const key = "LARP_TEXTURE_BUDGET_READS";
    const first = { TM_REQUESTS: 9007199254740999n, TM_VISITS: 20, TM_SKIP: 2 };
    const r = read(maskSample(1, first) + maskSample(2, {
        TM_REQUESTS: first.TM_REQUESTS + 6n, TM_VISITS: 33, TM_SKIP: 10,
    }));
    assert.equal(r.format, "vodka-trials-v30");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    assert.deepEqual(r.afterFirstSample.textureSearch, {
        requests: "6", visits: "13", skipped: "8", audited: "0", mismatch: "0",
    });
    assert.deepEqual(r.afterFirstSample.work, [key]);
    assert.deepEqual(r.afterFirstSample.fallback, []);
    assert.equal(r.cumulative.textureSearch.requests, String(first.TM_REQUESTS + 6n));
    const a = read(maskSample(1, { TM_AUDIT: 5, TM_VISITS: 9, TM_REQUESTS: 4 })).cumulative;
    assert.deepEqual(a.work, []);
    assert.deepEqual(a.observed, [key]);
    assert.equal(a.textureSearch.audited, "5");
    assert.equal(read(bindingSample(1)).cumulative.textureSearch, undefined);
});

test("v30 rejects failed comparisons and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "TM_MISMATCH", "PH_MISMATCH", "UH_MISMATCH", "DW_MISMATCH", "MR_MISMATCH", "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(maskSample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(maskSample(1) + maskSample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [maskSample(1) + bindingSample(2), bindingSample(1) + maskSample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of maskNames.slice(bindingNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(maskSample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(maskSample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(maskSample(1, { [key]: 1 }) + maskSample(2)), TrialError);
    }
});

function stepSample(n, values = {}) {
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v31 phase=play sample=" + n + " ";
    return prefix + stepNames.map(k => k + "=" + (values[k] ?? 0)).join(" ") + "\r\n";
}

test("v31 distinguishes completed release credits from eligible and pressured batches", () => {
    const key = "LARP_UPLOAD_HOLDS";
    const first = { RQ_CHECKED: 5, RQ_BATCHES: 2, RQ_STEPS: 2, RQ_BYTES: 9007199254740999n };
    const r = read(stepSample(1, first) + stepSample(2, {
        RQ_CHECKED: 8, RQ_BATCHES: 3, RQ_STEPS: 4, RQ_BYTES: first.RQ_BYTES + 8388608n, RQ_PRESSURE: 2,
    }));
    assert.equal(r.format, "vodka-trials-v31");
    assert.equal(r.scored, false);
    assert.equal(r.hardwareVerified, false);
    assert.deepEqual(r.afterFirstSample.releaseSteps, {
        checked: "3", batches: "1", steps: "2", bytes: "8388608", pressure: "2", mismatch: "0",
    });
    assert.deepEqual(r.afterFirstSample.work, [key]);
    assert.deepEqual(r.afterFirstSample.fallback, []);
    assert.equal(r.cumulative.releaseSteps.bytes, String(first.RQ_BYTES + 8388608n));
    const a = read(stepSample(1, { RQ_CHECKED: 2, RQ_PRESSURE: 2 })).cumulative;
    assert.deepEqual(a.work, []);
    assert.deepEqual(a.observed, [key]);
    assert.equal(read(maskSample(1)).cumulative.releaseSteps, undefined);
});

test("v31 rejects failed comparisons and refuses mixed or damaged samples", () => {
    for (const key of [...rejectedBuilds, "RQ_MISMATCH", "TM_MISMATCH", "PH_MISMATCH", "UH_MISMATCH", "DW_MISMATCH", "MR_MISMATCH", "FP_MISMATCH", "CR_MISMATCH", "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "ZLIB_FAILED"]) {
        assert.throws(() => read(stepSample(1, { [key]: 1 })), TrialError);
        assert.throws(() => read(stepSample(1) + stepSample(2, { [key]: 1 })), TrialError);
    }
    for (const raw of [stepSample(1) + maskSample(2), maskSample(1) + stepSample(2)]) {
        assert.throws(() => read(raw), TrialError);
    }
    for (const key of stepNames.slice(maskNames.length)) {
        const token = " " + key + "=0";
        for (const replacement of ["", token + token, token + "2", token + "x"]) {
            assert.throws(() => read(stepSample(1).replace(token, replacement)), TrialError);
        }
        assert.throws(() => read(stepSample(1, { [key]: 1n << 64n })), TrialError);
        assert.throws(() => read(stepSample(1, { [key]: 1 }) + stepSample(2)), TrialError);
    }
});

test("published Rust field names and the reader agree", () => {
    const src = readFileSync(new URL("../../crates/larp-gpu/src/trial_counts.rs", import.meta.url), "utf8");
    const table = /\bcounters!\s*\{([^}]+)\}/.exec(src);
    assert.ok(table);
    const keys = table[1].split(",").map(s => s.trim()).filter(Boolean);
    assert.deepEqual([...keys].sort(), [...stepNames].sort());
    assert.ok(src.includes('"VODKA trials v31 phase={phase} sample={sample}"'));
    assert.ok(src.includes('" {name}={value}"'));
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v31 phase=play sample=1 ";
    const value = (key, i) => [...rejectedBuilds, "BS_MISMATCH", "CBV_MISMATCH", "BH_MISMATCH", "CR_MISMATCH", "FP_MISMATCH", "MR_MISMATCH", "DW_MISMATCH", "UH_MISMATCH", "PH_MISMATCH", "TM_MISMATCH", "RQ_MISMATCH", "ZLIB_FAILED"].includes(key) ? 0 : i;
    const log = prefix + keys.map((k, i) => k + "=" + value(k, i)).join(" ") + "\n";
    const report = read(log).cumulative.counts;
    for (const [i, name] of keys.entries()) assert.equal(report[name], String(value(name, i)));
});
