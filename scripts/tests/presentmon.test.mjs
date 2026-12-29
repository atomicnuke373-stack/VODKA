import assert from "node:assert/strict";
import test from "node:test";
import { report, CaptureError } from "../lib/presentmon.mjs";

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
