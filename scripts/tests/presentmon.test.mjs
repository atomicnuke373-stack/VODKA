import assert from "node:assert/strict";
import test from "node:test";
import { report, reportWithBinds, CaptureError } from "../lib/presentmon.mjs";

// Synthetic rows only, with an absolute tick large enough to lose counter
// precision if the parser were to convert each timestamp to a JS number.
function capture(ids, { legacy = false, raw = false } = {}) {
    const head = [
        "Application", "ProcessID", "SwapChainAddress", "FrameType",
        raw ? "CPUStartQPC" : legacy ? "CPUStartQPCTime" : "CPUStartQPCTimeInMs",
        legacy ? "FrameTime" : "MsBetweenAppStart",
        ...["CPUBusy", "CPUWait", "GPUTime", "GPUBusy", "GPUWait"].map(x => (legacy ? "" : "Ms") + x),
        legacy ? "DisplayedTime" : "MsUntilDisplayed",
    ];
    let ticks = 18446744070000000000n;
    let clock = 4000000;
    const rows = ids.map(([t, cpu, gpu, wait, display = 1]) => {
        const values = ["private.exe", 98765, "0x123456789ABCDEF0", "Application",
            raw ? ticks : clock.toFixed(4), t, cpu, +(t - cpu).toFixed(4), gpu + wait, gpu, wait, display];
        ticks += BigInt(Math.round(t * 10000));
        clock += t;
        return values.join(",");
    });
    return "\uFEFF" + [head.join(","), ...rows].join("\r\n") + "\r\n";
}

const sample = [
    [10, 2, 9, 1], [20, 17, 6, 1], [25, 4, 19, 3, "NA"],
    [40, 20, 22, 5], [50, 10, 4, 10], [55, 15, 0, 0],
];

test("two metric formats and exact QPC deltas keep all application intervals", () => {
    for (const legacy of [true, false]) for (const raw of [true, false]) {
        const a = report(capture(sample, { legacy, raw }), raw ? 10000000 : undefined);
        assert.equal(a.diagnosticOnly, true);
        assert.equal(a.frames, 6);
        assert.equal(a.applicationIntervalFps, 30);
        assert.equal(a.slowestOnePercentFps, 18.1818);
        assert.equal(a.worstMs, 55);
        assert.equal(a.displaySamples.missing, 1);
        assert.equal(a.displaySamples.metric, legacy ? "DisplayedTime" : "MsUntilDisplayed");
        assert.equal(a.over60Budget, 5);
        assert.equal(a.over30Budget, 3);
        assert.equal(a.all.missingGpu, 1);
        assert.equal(a.pacing.over10Ms, 1);
        assert.equal(a.worstAndNeighbours.at(-1).gpuBusyMs, null);
        assert.deepEqual(a.busyOverBudgetOnLateFrames,
            { cpuOnly: 1, gpuOnly: 1, both: 1, neither: 1, unknownGpu: 1 });
        assert.doesNotMatch(JSON.stringify(a), /private\.exe|98765|123456789ABCDEF0|1844674407|4000000/);
    }
});

test("tail rounds up and mean uses time rather than averaging instantaneous FPS", () => {
    const a = report(capture([...Array(99).fill([10, 4, 5, 2]), [25, 5, 11, 8], [75, 5, 6, 4]]));
    assert.equal(a.tailFrames, 2);
    assert.equal(a.p99Ms, 25);
    assert.equal(a.slowestOnePercentFps, 20);
    assert.equal(a.applicationIntervalFps, 92.6606);
    assert.equal(a.pacing.over10Ms, 2);
    const b = report(capture([[16.6666, 10, 0, 0], [16.6667, 10, 0, 0]]));
    assert.equal(b.over60Budget, 1);
    assert.equal(b.withinRoundingOf60Budget, 2);
    assert.equal(b.late.gpuBusy, null);
});

test("no silent sample deletion and no clock, metric or identity substitutions", () => {
    const csv = capture(sample);
    const reject = (text, hz) => assert.throws(() => report(text, hz), CaptureError);
    for (const [was, changed] of [
        ["private.exe", "other.exe"], ["98765", "99999"], ["0x123456789ABCDEF0", "0x1"],
        ["0x123456789ABCDEF0", "0x0"], [",Application,", ",Repeated,"],
        [",Application,", ",Intel XeSS-FG,"], [",Application,", ",Unknown,"],
        ["FrameType", "Other"], ["CPUBusy", "CPUWait"], ["CPUStartQPCTimeInMs", "CPUStartTime"],
        ["4000010.0000", "4000000.0000"], ["4000010.0000", "4000012.0000"],
        [",10,2,8,", ",10,2,7,"], [",10,9,1,", ",10,9,0,"],
        [",10,2,8,", ",NA,2,8,"], [",10,2,8,", ",NaN,2,8,"],
        [",10,2,8,", ",10,-2,12,"], [",10,2,8,", ",0,0,0,"],
        [",NA\r\n", ",\r\n"], ["private.exe", "quoted,field"],
    ]) {
        assert.ok(csv.includes(was));
        reject(csv.replace(was, changed));
    }
    const lines = csv.split("\r\n");
    reject(lines.filter((_, i) => i !== 2).join("\r\n"));
    reject(lines.slice(0, 2).join("\r\n"));
    reject(csv + csv);
    reject("\n".repeat(100002));
    reject("A".repeat(4097) + "\nrow\nrow");
    reject(csv, 10000000);
    reject(capture(sample, { raw: true }));
    reject(capture(sample, { raw: true }), 999);
});

test("invalid rows produce a public-safe diagnostic", () => {
    const csv = capture(sample).replace("private.exe", "secret-data.exe");
    assert.throws(() => report(csv), error =>
        error instanceof CaptureError && error.message.includes("CSV row") && !error.message.includes("secret"));
});

test("same interval on either side of 60 Hz is visible without display inference", () => {
    const csv = capture([[16.6666, 10, 3, 8, "NA"], [16.6667, 10, 3, 8, "NA"]]);
    const result = report(csv);
    assert.equal(result.over60Budget, 1);
    assert.equal(result.displaySamples.missing, 2);
    assert.equal(result.frames, 2);
    assert.equal(result.applicationIntervalFps, 60.0001);
    const safe = report(capture([[12, 4, 6, 1], [10, 3, 3, 2]]));
    assert.equal(safe.late.count, 0);
    assert.equal(safe.late.cpuWait, null);
    assert.equal(safe.late.gpuWait, null);
});

test("isolated hitches and a steady deficit need different repairs", () => {
    const steady = report(capture(Array(100).fill([20, 10, 9, 1]))).budgetScenarios;
    assert.equal(steady.fps45.minimumFramesReducedToBudget, 0);
    assert.equal(steady.fps45.requiredMeanReductionMs, 0);
    assert.equal(steady.fps60.requiredMeanReductionMs, 3.333333);
    assert.equal(steady.fps60.requiredTimeReductionPercent, 16.6667);
    assert.equal(steady.fps60.minimumFramesReducedToBudget, 100);
    assert.equal(steady.fps60.slowestOnePercentToBudget.remainingMsPerFrame, 3.3);
    assert.equal(steady.fps60.hitches50MsToBudget.stillShortAtReportedPrecision, true);
    const single = report(capture([...Array(99).fill([15, 6, 2, 2]), [200, 4, 9, 3]])).budgetScenarios.fps60;
    assert.equal(single.minimumFramesReducedToBudget, 1);
    assert.equal(single.requiredMeanReductionMs, 0.183333);
    assert.deepEqual(single.hitches50MsToBudget, single.slowestOnePercentToBudget);
    assert.equal(single.hitches50MsToBudget.selectedFrames, 1);
    assert.equal(single.hitches50MsToBudget.stillShortAtReportedPrecision, false);
    assert.equal(single.hitches50MsToBudget.savedMsPerFrame, 1.833333);
    assert.equal(single.hitches50MsToBudget.remainingMsPerFrame, 0);
    const mixed = report(capture([...Array(95).fill([16, 1, 0, 0]), ...Array(5).fill([40, 7, 0, 0])]));
    assert.equal(mixed.budgetScenarios.fps60.minimumFramesReducedToBudget, 3);
    assert.equal(mixed.budgetScenarios.fps60.hitches50MsToBudget.selectedFrames, 0);
    assert.equal(mixed.budgetScenarios.fps60.slowestOnePercentToBudget.stillShortAtReportedPrecision, true);
});

test("budget comparisons preserve exact means and printed boundaries", () => {
    for (const [times, goal] of [[[10, 20, 20], "fps60"], [[16, 18, 20, 24, 26, 16, 20, 28, 32], "fps45"]]) {
        const a = report(capture(times.map(t => [t, 1, 0, 0]))).budgetScenarios;
        const b = report(capture(times.slice().reverse().map(t => [t, 1, 0, 0]))).budgetScenarios;
        assert.deepEqual(a, b);
        assert.equal(a[goal].minimumFramesReducedToBudget, 0);
        assert.ok(a[goal].overBudgetFrames > 0);
    }
    const a = report(capture([[16.6667, 1, 0, 0], [16.6667, 1, 0, 0]]));
    assert.equal(a.budgetScenarios.fps60.requiredMeanReductionMs, 0.000033);
    assert.equal(a.budgetScenarios.fps60.meanShortAtReportedPrecision, true);
    assert.equal(a.budgetScenarios.fps60.withinRounding, 2);
    assert.equal(a.budgetScenarios.fps60.minimumFramesReducedToBudget, 2);
    assert.equal(a.budgetScenarios.fps60.slowestOnePercentToBudget.stillShortAtReportedPrecision, true);
    const b = report(capture([[50, 2, 3, 1], [100, 2, 4, 4], [49.9999, 2, 1, 1]]));
    assert.equal(b.budgetScenarios.fps60.hitches50MsToBudget.selectedFrames, 2);
    assert.equal(b.budgetScenarios.fps60.slowestOnePercentToBudget.selectedFrames, 1);
    assert.equal(b.budgetScenarios.fps45.minimumFramesReducedToBudget, 3);
    const raw = capture(sample, { raw: true }).replace("18446744070000000000", "18446744073709551616");
    assert.throws(() => report(raw, 10000000), error =>
        error instanceof CaptureError && error.message.includes("QPC counter out of range"));
});

// Simulate one process on a ten MHz clock, beyond Number's integer range.
const epoch = 901234567890123456n;
const offset = ms => epoch + BigInt(Math.round(ms * 10000));
const windowLine = body => "INFO larp_gpu::trial_counts::bind_windows: VODKA bind window v1 " + body + "\r\n";
const startLine = windowLine("open origin=" + offset(-40) + " pid=98765 hz=10000000 limit=500");
function eventLine(n, start, enter, leave, stop, attrs = {}) {
    const { kind = "graphics", phase = "first", variant = false, primed = false, guard = "none" } = attrs;
    return windowLine("event origin=" + offset(-40) + " n=" + n + " start=" + offset(start) +
        " enter=" + offset(enter) + " leave=" + offset(leave) + " stop=" + offset(stop) +
        " kind=" + kind + " class=" + phase + " variant=" + variant + " primed=" + primed +
        " guard=" + guard + " us=" + Math.max(500, Math.ceil((stop - start) * 1000)));
}
const playLine = (n, t = 250) => windowLine("play origin=" + offset(-40) + " end=" + offset(t) + " events=" + n);
const fixtureCSV = (legacy = false) => capture(sample, { legacy, raw: true }).replace(/1844674407\d{10}/g,
    s => String(epoch + BigInt(s) - 18446744070000000000n));
const windows = [
    eventLine(1, 7, 8, 15, 16, { primed: true }),
    eventLine(2, 11, 14, 19, 20, { kind: "compute", phase: "repeat", guard: "busy_done" }),
    eventLine(3, 54, 55, 56, 58, { phase: "concurrent_first", variant: true }),
];
const fixtureLog = startLine + windows[1] + windows[0] + windows[2] + playLine(3);

test("raw frame starts align both metrics formats and count simultaneous calls once", () => {
    for (const legacy of [false, true]) {
        const z = reportWithBinds(fixtureCSV(legacy), fixtureLog);
        assert.equal(z.diagnosticOnly, true);
        assert.equal(z.hardwareVerified, false);
        assert.equal(z.scored, false);
        assert.equal(z.omittedFinalRow, true);
        assert.equal(z.all.frames, 5);
        assert.equal(z.all.affected, 4);
        assert.equal(z.all.elapsedMs, 145);
        assert.equal(z.all.overlapMs, 17);
        assert.equal(z.all.simultaneousMs, 5);
        assert.equal(z.all.insideApiMs, 12);
        assert.equal(z.all.outsideAllApisMs, 5);
        assert.equal(z.all.contendedBeforeApiMs, 3);
        assert.equal(z.all.computeApiMs, 5);
        assert.equal(z.all.unprimedBaseFirstMs, 0);
        assert.equal(z.all.variantApiMs, 1);
        assert.equal(z.late45.frames, 3);
        assert.equal(z.late60.frames, 4);
        assert.equal(z.late60.withoutObservedBind, 1);
        assert.equal(z.late60.stillLateRemovingApi, 3);
        assert.equal(z.late60.stillLateRemovingAllOverlap, 3);
        assert.equal(z.worst.csvRow, 6);
        assert.equal(z.worst.overlapMs, 0);
        assert.equal(z.slowestOnePercent.frames, 1);
        assert.deepEqual(z.calls, { total: 3, first: 1, repeat: 1, concurrent: 1,
            compute: 1, variants: 1, prewarmed: 1, contended: 1 });
        assert.doesNotMatch(JSON.stringify(z), /private|98765|123456789ABCDEF0|90123456|origin=|tick=/i);
    }
});

test("edge contacts retain tick uncertainty and clip both ends of the capture", () => {
    const csv = fixtureCSV();
    const log = startLine + eventLine(1, -2, -1, 1, 2) + eventLine(2, 144, 145, 146, 147) + playLine(2);
    const z = reportWithBinds(csv, log);
    assert.equal(z.all.overlapMs, 3);
    assert.equal(z.all.insideApiMs, 1);
    assert.equal(z.all.lowerMs, 2.9998);
    assert.equal(z.all.upperMs, 3.0002);
    assert.equal(z.worst.overlapMs, 1);
    assert.equal(z.all.unprimedBaseFirstMs, 1);
    const touch = reportWithBinds(csv, startLine + eventLine(1, 8, 9, 10, 10) + playLine(1));
    assert.equal(touch.late60.affected, 0);
    assert.equal(touch.late60.uncertain, 1);
    assert.equal(touch.late60.upperMs, 0.0001);
    assert.equal(touch.late60.withoutObservedBind, 3);
    const empty = reportWithBinds(csv, startLine + playLine(0));
    assert.equal(empty.calls.total, 0);
    assert.equal(empty.late60.withoutObservedBind, 4);
});

test("a missing counter stamp or damaged sequence rejects the complete trace", () => {
    const csv = fixtureCSV();
    for (const log of [
        "", "other\n", fixtureLog.slice(0, -2), fixtureLog + "\0\n", startLine,
        startLine + startLine + playLine(0), startLine + playLine(1),
        windows[0] + startLine + playLine(1),
        startLine + windows[1] + playLine(1), startLine + windows[0] + windows[0] + playLine(2),
        startLine + windows[0] + playLine(0), startLine + playLine(0, 145),
        fixtureLog + playLine(2, 255), fixtureLog + playLine(3, 234),
        fixtureLog.replace(" n=1 ", " n=01 "), fixtureLog.replace(" n=2 ", " n=65537 "),
        fixtureLog.replace("enter=" + offset(14), "enter=0"),
        fixtureLog.replace("start=" + offset(7), "start=" + offset(9)),
        fixtureLog.replace("leave=" + offset(15), "leave=" + offset(18)),
        fixtureLog.replace("leave=" + offset(15), "leave=" + offset(7)),
        fixtureLog.replace("primed=true", "primed=1"), fixtureLog.replace("guard=none", "guard=bad"),
        fixtureLog.replace("variant=false primed=true", "variant=true primed=true"),
        fixtureLog.replace("us=9000", "us=500"), fixtureLog.replace("us=9000", "us=499"),
        fixtureLog.replace("window v1", "window v3"), fixtureLog.replace("INFO ", "WARN "),
        fixtureLog.replace("INFO ", "INFO private "), fixtureLog.replace("trial_counts", "other"),
        fixtureLog.replace("pid=98765", "pid=98764"), fixtureLog.replace("hz=10000000", "hz=1000"),
        fixtureLog.replace("origin=" + offset(-40), "origin=" + offset(-30)),
        fixtureLog.replace("limit=500", "limit=9223372036854775808"),
        fixtureLog.replace("start=", "start=0 start="), fixtureLog.replace(" pid=", " file=private pid="),
        fixtureLog.replace("hz=10000000", "hz=10000000" + "0".repeat(1001)),
    ]) {
        assert.throws(() => reportWithBinds(csv, log), e =>
            e instanceof CaptureError && !/private|9876|123456789ABCDEF0|90123456|origin=|tick=/i.test(e.message));
    }
});

test("a trace cannot substitute a translated clock, generated frame or other swap chain", () => {
    for (const csv of [capture(sample), capture(sample, { legacy: true }),
        fixtureCSV().replace("Application,", "Other,"),
        fixtureCSV().replace(",Application,", ",Repeated,"),
        fixtureCSV().replace("ABCDEF0", "ABCDEF1"),
        fixtureCSV().replace(String(offset(0)), String(offset(0.25))),
        fixtureCSV().replaceAll("98765", "98766"),
    ]) assert.throws(() => reportWithBinds(csv, fixtureLog), CaptureError);
    const colored = fixtureLog.replaceAll("INFO ", "\x1b[32mINFO\x1b[0m ");
    assert.deepEqual(reportWithBinds(fixtureCSV(), colored), reportWithBinds(fixtureCSV(), fixtureLog));
});

test("independent tick bitmap agrees with nested and reordered concurrent calls", () => {
    const csv = fixtureCSV();
    let seed = 3497;
    const draw = m => ((seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0) % m);
    // Exhaustively mark every tenth millisecond. The reader gets no grid hints.
    for (let trial = 0; trial < 32; trial++) {
        const outer = new Uint8Array(1450), api = new Uint8Array(1450);
        let lines = "";
        for (let n = 1; n <= 64; n++) {
            const start = draw(1600) - 50;
            const enter = start + draw(20);
            const leave = enter + draw(30);
            const stop = leave + draw(8);
            lines = eventLine(n, start / 10, enter / 10, leave / 10, stop / 10) + lines;
            for (let i = Math.max(0, start); i < Math.min(stop, 1450); i++) outer[i]++;
            for (let i = Math.max(0, enter); i < Math.min(leave, 1450); i++) api[i]++;
        }
        const z = reportWithBinds(csv, startLine + lines + playLine(64));
        for (const [group, from] of [[z.all, 0], [z.late60, 100], [z.late45, 300], [z.worst, 950]]) {
            assert.equal(group.overlapMs, outer.slice(from).filter(Boolean).length / 10);
            assert.equal(group.simultaneousMs, outer.slice(from).filter(x => x > 1).length / 10);
            assert.equal(group.insideApiMs, api.slice(from).filter(Boolean).length / 10);
        }
    }
});

test("a logger loss notice invalidates even a contiguous empty timeline", () => {
    const csv = fixtureCSV();
    const lost = "[logging: dropped 2 events while output was slow]\n";
    const empty = startLine + playLine(0, 147);
    for (const log of [empty + lost, lost + fixtureLog, startLine + lost + playLine(0),
        fixtureLog + lost, fixtureLog + lost.replace("2", "1").replace("\n", "\r\n")]) {
        assert.throws(() => reportWithBinds(csv, log), e =>
            e instanceof CaptureError && e.message === "The logger dropped events. Repeat the diagnostic.");
    }
});
