import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { names, reader, TrialError } from "../lib/trial-report.mjs";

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

test("published Rust field names and the reader agree", () => {
    const src = readFileSync(new URL("../../crates/larp-gpu/src/trial_counts.rs", import.meta.url), "utf8");
    const table = /\bcounters!\s*\{([^}]+)\}/.exec(src);
    assert.ok(table);
    const keys = table[1].split(",").map(s => s.trim()).filter(Boolean);
    assert.deepEqual(keys.sort(), [...names].sort());
    assert.ok(src.includes('"VODKA trials v1 phase={phase} sample={sample}"'));
    assert.ok(src.includes('" {name}={value}"'));
    const prefix = "INFO larp_gpu::trial_counts: VODKA trials v1 phase=play sample=1 ";
    const log = prefix + keys.map((k, i) => k + "=" + i).join(" ") + "\n";
    const report = read(log).cumulative.counts;
    for (const [i, name] of keys.entries()) assert.equal(report[name], String(i));
});
