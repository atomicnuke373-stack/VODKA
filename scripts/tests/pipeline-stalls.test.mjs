import assert from "node:assert/strict";
import test from "node:test";
import { addBind, parseBind, selectKeys, MAX_KEYS } from "../lib/pipeline-stalls.mjs";

const name = i => i.toString(16).padStart(32, "0");
const a = name(10), b = name(11), c = name(12);
const line = (key, us, kind = "graphics", bind = "repeat") =>
    '2026-01-01T00:00:00Z INFO gpu: PSO bind: SetPipelineState elapsed_us=' + us
    + ' bind="' + bind + '" kind="' + kind + '" prewarmed=false list=7 pso=0x1 blob=' + key + ' shaders=[mesh, pixel]';
const run = (id, entries) => ({ id, totals: new Map(entries) });

test("graphics records can carry quotes and colour", () => {
    assert.deepEqual(parseBind(line(a, 500, "graphics", "first")), { key: a, us: 500 });
    const input = line(b, 1420).replace('"repeat"', "repeat").replace("blob=", "\x1b[2mblob\x1b[0m=");
    assert.deepEqual(parseBind(input), { key: b, us: 1420 });
    assert.equal(parseBind("unrelated logging"), null);
});

test("prefer measured API cost and exclude concurrent waiting", () => {
    assert.deepEqual(parseBind(line(a, 890) + " api_us=670"), { key: a, us: 670 });
    for (const row of [line(a, 499), line(a, 890) + " api_us=450", line(a, 5000, "compute"),
                       line(a, 5000, "graphics", "concurrent_first")]) {
        assert.equal(parseBind(row), null);
    }
});

test("invalid, primed and incomplete evidence fails before ranking", () => {
    const ok = line(a, 800);
    for (const bad of [line("bad", 900), line(a.toUpperCase(), 900), line(a, -4), line(a, "1.2"),
        line(a, Number.MAX_SAFE_INTEGER + 1), ok + " api_us=801", ok + " api_us=", ok + " blob=" + a,
        ok.replace("prewarmed=false", "prewarmed=true"), ok.replace("prewarmed=false", ""),
        ok.replace("repeat", "other"), "PSO prebind: startup totals", "[logging: dropped 2 events while output was slow]"]) {
        assert.throws(() => parseBind(bad));
    }
});

test("two stalls in one run cannot stand in for two independent walks", () => {
    const totals = new Map();
    addBind(totals, line(a, 501));
    addBind(totals, line(a, 999));
    assert.equal(totals.get(a), 1500);
    const first = { id: "first", totals };
    assert.throws(() => selectKeys([first]));
    assert.throws(() => selectKeys([first, first]));
    assert.throws(() => selectKeys([first, run("second", [[b, 901]])]));
    assert.throws(() => selectKeys([first, run("second", [])]));
    assert.throws(() => selectKeys([first, run("second", [["bogus", 501]])]));
});

test("sort by coverage, lower median time and stable name", () => {
    const runs = [
        run("a", [[c, 500], [b, 900], [a, 800], [name(13), 9999999]]),
        run("b", [[c, 500], [a, 9999999], [b, 900]]),
        run("c", [[c, 500]]),
    ];
    const chosen = selectKeys(runs, 2);
    assert.equal(chosen.observed, 4);
    assert.equal(chosen.recurring, 3);
    assert.equal(chosen.value, "keys:" + c + "," + b);
    assert.deepEqual(selectKeys(runs.slice().reverse(), 2), chosen);
    const ties = ["r", "s"].map(id => run(id, [[b, 700], [a, 700]]));
    assert.equal(selectKeys(ties).value, "keys:" + a + "," + b);
});

test("require at least half of larger control sets", () => {
    const runs = Array.from({ length: 5 }, (_, index) => run(String(index), [[a, 500], [index < 2 ? b : c, 900]]));
    assert.equal(selectKeys(runs).value, "keys:" + a + "," + c);
});

test("bounded profile matches the renderer input format", () => {
    const many = Array.from({ length: 521 }, (_, i) => [name(i), 500 + i]);
    const runs = [run("one", many), run("two", many)];
    assert.equal(MAX_KEYS, 512);
    assert.equal(selectKeys(runs).selected.length, 128);
    const chosen = selectKeys(runs, MAX_KEYS);
    assert.equal(chosen.selected.length, MAX_KEYS);
    assert.equal(chosen.value.length, 5 + 33 * MAX_KEYS - 1);
    assert.match(chosen.value, /^keys:[a-f0-9]{32}(,[a-f0-9]{32}){511}$/);
    for (const limit of [0, 1.25, 513, NaN]) assert.throws(() => selectKeys(runs, limit));
});
