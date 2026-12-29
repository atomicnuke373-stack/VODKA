import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { names, allNames, reader, TrialError } from "../lib/trial-report.mjs";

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

test("published Rust field names and the reader agree", () => {
    const src = readFileSync(new URL("../../crates/larp-gpu/src/trial_counts.rs", import.meta.url), "utf8");
    const table = /\bcounters!\s*\{([^}]+)\}/.exec(src);
    assert.ok(table);
    const keys = table[1].split(",").map(s => s.trim()).filter(Boolean);
    assert.deepEqual(keys.sort(), [...allNames].sort());
    assert.ok(src.includes('"VODKA trials v2 phase={phase} sample={sample}"'));
    assert.ok(src.includes('" {name}={value}"'));
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v2 phase=play sample=1 ";
    const log = prefix + keys.map((k, i) => k + "=" + i).join(" ") + "\n";
    const report = read(log).cumulative.counts;
    for (const [i, name] of keys.entries()) assert.equal(report[name], String(i));
});
