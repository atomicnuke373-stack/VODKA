import assert from "node:assert/strict";
import test from "node:test";
import { addBind, addFirst, addListBind, addTiming, isTrainingBind, parseBind, selectFirstKeys, selectListKeys, selectKeys, MAX_KEYS } from "../lib/pipeline-stalls.mjs";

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

test("timing report separates the driver call from slow outer intervals", () => {
    const groups = new Map();
    const fastApi = line(a, 2300, "graphics", "concurrent_first").replace(" bind=", " api_us=7 bind=");
    const slowApi = line(b, 750, "graphics", "concurrent_first") + " api_us=600";
    const primed = line(c, 600, "compute", "first").replace("prewarmed=false", "prewarmed=true") + " api_us=500";
    assert.equal(addTiming(groups, "PSO prebind: startup totals"), false);
    assert.equal(addTiming(groups, line(b, 499) + " api_us=499"), false);
    for (const row of [fastApi, slowApi, primed]) assert.equal(addTiming(groups, row), true);
    assert.deepEqual(groups.get("graphics.concurrent_first"), {
        calls: 2, prewarmed: 0, slowApi: 1, slowOuterOnly: 1,
        elapsedUs: 3050, apiUs: 607, outsideApiUs: 2443,
    });
    assert.deepEqual(groups.get("compute.first"), {
        calls: 1, prewarmed: 1, slowApi: 1, slowOuterOnly: 0,
        elapsedUs: 600, apiUs: 500, outsideApiUs: 100,
    });
    assert.equal(groups.size, 2);
    assert.equal(parseBind(fastApi), null);
    assert.equal(parseBind(slowApi), null);
    assert.throws(() => parseBind(primed));
});

test("never fabricate API time from old logs or invalid measurements", () => {
    const groups = new Map();
    const legacy = line(a, 710);
    assert.deepEqual(parseBind(legacy), { key: a, us: 710 });
    for (const row of [legacy, legacy + " api_us=711", legacy + " api_us=1 api_us=1",
                       legacy + " api_us=-1", "[logging: dropped 1 event]"]) {
        assert.throws(() => addTiming(groups, row));
    }
    assert.equal(groups.size, 0);
    assert.equal(addTiming(groups, line(a, Number.MAX_SAFE_INTEGER) + " api_us=0"), true);
    assert.throws(() => addTiming(groups, legacy + " api_us=700"));
    assert.equal(groups.get("graphics.repeat").calls, 1);
});

test("a long guard delay alone cannot add a pipeline to the selection", () => {
    const runs = ["one", "two"].map(id => {
        const totals = new Map();
        assert.equal(addBind(totals, line(a, 95000) + " api_us=3"), false);
        assert.equal(addBind(totals, line(b, 900) + " api_us=500"), true);
        return { id, totals };
    });
    assert.equal(selectKeys(runs).value, "keys:" + b);
});

test("a variant is reported separately and never trains the base description", () => {
    const base = line(a, 3000) + " api_us=1100";
    const variant = base + " variant=true";
    assert.deepEqual(parseBind(base + " variant=false"), { key: a, us: 1100 });
    assert.equal(parseBind(variant), null);
    const groups = new Map();
    assert.equal(addTiming(groups, variant), true);
    assert.equal(groups.get("graphics.variant").apiUs, 1100);
    assert.equal(groups.has("graphics.repeat"), false);
    for (const suffix of [" variant=", " variant=0", " variant=true variant=false"]) {
        assert.throws(() => parseBind(base + suffix));
    }
});

const traced = (gate, us, slots, key = a, api = 11, total = 900, bind = "first") =>
    line(key, total, "graphics", bind).replace("INFO gpu:", " INFO larp_gpu::draw:") +
    ' api_us=' + api + ' guard="' + gate + '" guard_us=' + us + ' guard_slots=' + slots;

test("separate acquisition from the API and other elapsed work", () => {
    const map = new Map();
    const rows = [
        traced("none", 0, 0, a, 600), traced("ready", 3, 4096),
        traced("busy_first", 612, 4096), traced("busy_done", 861, 4096),
    ];
    for (const row of rows) assert.equal(addTiming(map, row), true);
    const total = map.get("graphics.first");
    assert.equal(total.calls, 4);
    assert.equal(total.elapsedUs, 3600);
    assert.equal(total.apiUs, 633);
    assert.equal(total.outsideApiUs, 2967);
    assert.deepEqual(total.guard, {
        stripes: 4096, none: 1, ready: 1, busy_done: 1, busy_first: 1,
        acquisitionUs: 1476, busyDoneUs: 861, busyFirstUs: 612, otherUs: 1491,
    });
    assert.deepEqual(parseBind(rows[0]), { key: a, us: 600 });
    assert.equal(parseBind(rows[2]), null);
    assert.equal(parseBind(traced("busy_first", 120, 64, b, 550, 780, "concurrent_first")), null);
    assert.equal(JSON.stringify(total).includes(a), false);
});

test("reject misleading guard records and mixed timing inputs", () => {
    const clean = traced("busy_first", 880, 64);
    for (const bad of [traced("bad", 1, 64), traced("none", 1, 0), traced("none", 0, 64),
        traced("busy_done", 2, 0), traced("ready", 2, 128), traced("ready", 890, 4096),
        clean.replace(" api_us=11", ""), clean.replace("guard_us=880", "guard_us="),
        clean.replace("guard_slots=64", "guard_slots=064"), clean.replace('guard="busy_first"', ""),
        clean + " guard_slots=64", clean + " guard=", clean + " guard_us=bad",
        clean.replace("INFO", "WARN"), "WARN unrelated: " + clean, clean.replace("larp_gpu", "mock_larp_gpu")]) {
        assert.throws(() => addTiming(new Map(), bad));
        assert.throws(() => parseBind(bad));
    }
    const old = line(a, 800) + " api_us=11";
    for (const [left, right] of [[clean, old], [old, clean],
        [clean, traced("ready", 33, 4096, b, 10, 850, "repeat")]]) {
        const map = new Map();
        assert.equal(addTiming(map, left), true);
        const first = JSON.stringify([...map]);
        assert.throws(() => addTiming(map, right));
        assert.equal(JSON.stringify([...map]), first);
    }
});

test("spread timing keeps actual API time separate even under a long wait", () => {
    const totals = new Map();
    const logged = [
        traced("none", 0, 0, a, 610), traced("ready", 1, 65536, a, 550),
        traced("busy_first", 730, 65536, a, 10), traced("busy_done", 880, 65536, a, 8),
    ];
    for (const entry of logged) assert.equal(addTiming(totals, entry), true);
    const summary = totals.get("graphics.first");
    assert.equal(summary.guard.stripes, 65536);
    assert.equal(summary.guard.acquisitionUs, 1611);
    assert.equal(summary.guard.busyFirstUs, 730);
    assert.equal(summary.guard.busyDoneUs, 880);
    assert.equal(summary.apiUs, 1178);
    assert.equal(summary.slowApi, 2);
    assert.equal(summary.slowOuterOnly, 2);
    assert.equal(parseBind(logged[2]), null);
    assert.equal(parseBind(logged[3]), null);
    assert.equal(JSON.stringify(summary).includes(a), false);
    for (const invalid of [65535, 65537, 0, 32768]) {
        assert.throws(() => addTiming(new Map(), traced("ready", 10, invalid)));
    }
});

test("exclude mixed guard settings before filtering and across training walks", () => {
    const fast = traced("ready", 3, 65536, a, 20, 30);
    for (const slots of [64, 4096]) {
        const slow = traced("ready", 3, slots, a, 620);
        for (const collect of [addBind, addTiming]) {
            for (const [left, right] of [[slow, fast], [fast, slow]]) {
                const groups = new Map();
                collect(groups, left);
                const original = JSON.stringify([...groups]);
                assert.throws(() => collect(groups, right));
                assert.equal(JSON.stringify([...groups]), original);
            }
        }
    }
    const walk = (id, input) => {
        const totals = new Map();
        assert.equal(addBind(totals, input), true);
        return { id, totals };
    };
    const original = walk("a", traced("ready", 1, 64, a, 600));
    const spread = walk("b", traced("busy_first", 80, 65536, a, 600));
    const unknown = walk("c", traced("none", 0, 0, a, 610));
    const second = walk("d", traced("ready", 0, 65536, a, 720));
    assert.equal(selectKeys([spread, second]).value, "keys:" + a);
    assert.throws(() => selectKeys([spread, unknown, original]));
    assert.throws(() => selectKeys([unknown, original, spread]));
    assert.throws(() => selectKeys([spread, walk("e", line(a, 777))]));
    assert.throws(() => selectKeys([walk("f", line(a, 650)), walk("g", line(a, 700) + " api_us=611")]));
});

const cold = (key, api = 620, kind = "graphics", bind = "first", wait = "ready", slots = 4096) =>
    traced(wait, 10, slots, key, api, api + 500, bind).replace('kind="graphics"', 'kind="' + kind + '"') +
    " variant=false";

test("first-use lists require actual guarded driver stalls for a base object", () => {
    const data = new Map();
    for (const row of [
        cold(a, 499), cold(a, 720, "compute", "repeat"), cold(b, 800, "graphics", "concurrent_first"),
        cold(c, 710, "compute", "first", "busy_done"), cold(b).replace("variant=false", "variant=true"),
        traced("none", 0, 0, a, 700) + " variant=false", "unrelated message",
    ]) assert.equal(addFirst(data, row), false);
    assert.equal(data.size, 0);
    for (const row of [cold(a, 500), cold(a, 970), cold(a, 830), cold(a, 620, "compute", "first", "busy_first")]) {
        assert.equal(addFirst(data, row), true);
    }
    assert.deepEqual([...data], [["g" + a, 970], ["c" + a, 620]]);
});

test("first-use selection rejects unguarded mixed primed or ambiguous training data", () => {
    for (const row of [
        line(a, 999), traced("ready", 1, 4096), cold(a).replace("variant=false", "variant=0"),
        cold(a).replace("prewarmed=false", "prewarmed=true"), cold(a).replace("guard_us=10", "guard_us=9999"),
        cold(a).replace("larp_gpu::draw", "launcher"), cold(a).replace("api_us=620", ""),
        "[logging: dropped 10]", "INFO PSO prebind: first-use totals", cold(a) + " blob=" + a,
        cold(a) + ' kind="broken', cold(a) + ' elapsed_us="', cold(a) + ' \ufffd',
    ]) assert.throws(() => addFirst(new Map(), row));
    const totals = new Map();
    addFirst(totals, cold(a));
    assert.throws(() => addFirst(totals, cold(b, 10, "compute", "repeat", "ready", 64)));
    const second = new Map();
    addFirst(second, cold(a, 590, "graphics", "first", "busy_first", 64));
    assert.throws(() => selectFirstKeys([{ id: "a", totals }, { id: "b", totals: second }]));
});

test("first-use ranking counts sessions before the lower median and retains stage tags", () => {
    const left = run("left", [["g" + a, 501], ["c" + b, 999], ["c" + c, 2201]]);
    const right = run("right", [["g" + a, 551], ["c" + b, 720]]);
    const third = run("third", [["g" + a, 600]]);
    const result = selectFirstKeys([left, right, third]);
    assert.equal(result.value, "first:g" + a + ",c" + b);
    assert.deepEqual(result.selected, [
        { key: "g" + a, runs: 3, lowerMedianUs: 551 },
        { key: "c" + b, runs: 2, lowerMedianUs: 720 },
    ]);
    assert.equal(selectFirstKeys([left, right], 1).value, "first:c" + b);
    assert.throws(() => selectFirstKeys([left, left]));
    assert.throws(() => selectFirstKeys([left, run("only", [["g" + c, 800]])]));
    assert.throws(() => selectKeys([left, right]));
    for (const bad of [a, "g" + a.toUpperCase(), "x" + a, "g" + a + " ", "gc" + a]) {
        assert.throws(() => selectFirstKeys([left, run("other", [[bad, 600]])]));
    }
});

test("first-use ranking preserves the full 512 slot limit for mixed graphics and compute", () => {
    const entries = Array.from({ length: MAX_KEYS + 1 }, (_, i) => [(i % 2 ? "c" : "g") + name(i), 501 + i]);
    const logs = [run("a", entries), run("b", entries.slice().reverse())];
    const selected = selectFirstKeys(logs, MAX_KEYS);
    assert.equal(selected.selected.length, 512);
    assert.equal(selected.value.length, 6 + 512 * 34 - 1);
    assert.equal(selected.value.split(",").length, MAX_KEYS);
    assert.equal(selected.value.endsWith("c" + name(1)), true);
    assert.throws(() => selectFirstKeys(logs, MAX_KEYS + 1));
});

const listLine = (key, list, kind = "compute", api = 800, bind = "first") =>
    cold(key, api, kind, bind) + ' command_list="' + list + '"';
function listRun(id, rows) {
    const totals = new Map();
    for (const row of rows) addListBind(totals, row);
    return { id, totals };
}

test("list training pairs identical blobs across direct and compute command lists", () => {
    const left = listRun("left", [
        listLine(c, "direct", "graphics", 610), listLine(a, "compute"),
        listLine(b, "direct", "compute", 700), listLine(a, "compute", "compute", 900),
    ]);
    const right = listRun("right", [
        listLine(a, "compute", "compute", 960).replace('"compute"', "compute"),
        listLine(c, "direct", "graphics", 900), listLine(b, "direct", "compute", 680),
    ]);
    const result = selectListKeys([left, right]);
    assert.equal(result.ambiguous, 0);
    assert.equal(result.computeLists, 1);
    assert.equal(result.control, "first:c" + a + ",c" + b + ",g" + c);
    assert.equal(result.value, "lists:a" + a + ",c" + b + ",g" + c);
    assert.deepEqual(result.selected.map(r => r.lowerMedianUs), [900, 680, 610]);
    assert.equal(result.control, selectFirstKeys([left, right]).value);
});

test("unranked repeats prevent an ambiguous compute list choice across runs", () => {
    const rows = [listLine(a, "compute"), listLine(b, "compute"), listLine(a, "direct", "graphics")];
    const left = listRun("l", rows);
    const right = listRun("r", [...rows, listLine(a, "direct", "compute", 35, "repeat"),
        listLine(b, "direct").replace("variant=false", "variant=true")]);
    const answer = selectListKeys([left, right]);
    assert.equal(answer.ambiguous, 1);
    assert.equal(answer.control, "first:c" + b + ",g" + a);
    assert.equal(answer.value, "lists:a" + b + ",g" + a);
    assert.deepEqual([...left.totals.keys()], ["c" + a, "c" + b, "g" + a]);
    assert.throws(() => selectListKeys([left, left]));
    assert.throws(() => selectListKeys([left, run("missing", [["c" + a, 800]])]));
});

test("list training rejects malformed or missing types and primed logs", () => {
    const good = listLine(a, "compute");
    for (const bad of [cold(a, 950, "compute"), listLine(a, "compute", "graphics"),
        listLine(a, "copy"), good + " command_list=", good + " command_list=compute",
        good.slice(0, -1), good + "x", good.replace("ready", "bogus"),
        good.replace("prewarmed=false", "prewarmed=true"), good.replace(" variant=false", ""),
        "[logging: dropped 1 event]", "PSO prebind: startup totals"]) {
        assert.throws(() => addListBind(new Map(), bad));
    }
    assert.equal(addListBind(new Map(), "not a bind"), false);
    assert.ok(addListBind(new Map(), good.replace('command_list="compute"', "command_list=compute")));
    assert.ok(addFirst(new Map(), cold(a, 950, "compute")));
});

test("a matched list comparison must actually warm at least one compute list", () => {
    const rows = [listLine(a, "direct", "compute", 900), listLine(b, "compute", "compute", 550)];
    const left = listRun("l", rows);
    const right = listRun("r", rows);
    assert.throws(() => selectListKeys([left, right], 1));
    assert.equal(selectListKeys([left, right], 2).computeLists, 1);
    assert.throws(() => selectListKeys([left, listRun("r", [rows[0]])]));
});

test("list selection keeps stage identity at the 512 target boundary", () => {
    const rows = Array.from({ length: 513 }, (_, i) =>
        listLine(name(i), i % 2 ? "direct" : "compute", "compute", 500 + i));
    const runs = [listRun("one", rows), listRun("two", rows.slice().reverse())];
    const result = selectListKeys(runs, 512);
    assert.equal(result.computeLists, 256);
    assert.equal(result.value.length, 6 + 512 * 34 - 1);
    assert.equal(result.control, selectFirstKeys(runs, 512).value);
    assert.throws(() => selectListKeys(runs, 513));
});

test("unranked binds still belong to the control session for both training modes", () => {
    const fast = listLine(c, "direct", "compute", 8, "repeat");
    assert.equal(addListBind(new Map(), fast), false);
    for (const collect of [addListBind, addFirst]) {
        assert.ok(isTrainingBind(collect, fast));
        assert.ok(isTrainingBind(collect, fast.replace("bind:", "\x1b[2mbind:\x1b[0m")));
        assert.equal(isTrainingBind(collect, "unrelated SetPipelineState"), false);
    }
    assert.equal(isTrainingBind(addTiming, fast), false);
    assert.equal(isTrainingBind(addBind, fast), false);
});
