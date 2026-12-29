// Offline PresentMon 2.6.1 diagnostics. Never echo process names, identifiers,
// swap-chain addresses, absolute timestamps, file names or raw CSV rows.
import { correlate } from "./bind-windows.mjs";

const required = ["Application", "ProcessID", "SwapChainAddress", "FrameType"];
const clocks = [
    "CPUStartQPC", "CPUStartQPCTime", "CPUStartQPCTimeInMs",
    "CPUStartTimeInMs", "CPUStartTimeInSeconds",
];

export class CaptureError extends Error {}

function check(ok, message, row) {
    if (!ok) throw new CaptureError((row ? "CSV row " + row + ". " : "") + message);
}

function number(value, row) {
    check(value.length <= 32 && /^\d+(?:\.\d+)?$/.test(value), "Invalid numeric metric.", row);
    const n = Number(value);
    check(Number.isFinite(n) && n <= Number.MAX_SAFE_INTEGER, "Metric out of range.", row);
    return n;
}

function schema(header, hz) {
    const fields = header.split(",");
    const ids = new Map(fields.map((name, i) => [name, i]));
    check(fields.length <= 128 && fields.length === ids.size && fields.every(x => /^[a-zA-Z][a-zA-Z0-9_]*$/.test(x)),
        "Invalid or duplicate column name.");
    const legacy = ids.has("FrameTime");
    check(legacy !== ids.has("MsBetweenAppStart"), "Use one supported PresentMon metrics format.");
    const clock = clocks.filter(x => ids.has(x));
    check(clock.length === 1 && !ids.has("CPUStartTime") && !ids.has("CPUStartDateTime"),
        "Use --qpc_time_ms or raw CPUStartQPC with an explicit frequency.");
    const raw = clock[0] === "CPUStartQPC";
    check(raw ? Number.isSafeInteger(hz) && hz > 0 : hz === undefined,
        "Supply --qpc-hz only for a raw CPUStartQPC counter. Use the recording machine's actual frequency.");
    const ms = legacy ? "" : "Ms";
    const interval = legacy ? "FrameTime" : "MsBetweenAppStart";
    const display = legacy ? "DisplayedTime" : "MsUntilDisplayed";
    const work = ["CPUBusy", "CPUWait", "GPUTime", "GPUBusy", "GPUWait"].map(x => ms + x);
    check([...required, interval, display, ...work].every(x => ids.has(x)),
        "Need CPU, GPU, display and frame type tracking. Include --track_frame_type and keep dropped frames.");
    return { ids, raw, clock: clock[0], legacy, work, interval, display };
}

function read(csv, hz, raw = false) {
    check(typeof csv === "string" && csv.length <= 32 * 1024 * 1024, "Use a completed UTF-8 CSV up to 32 MiB.");
    // Bound the number of entries before allocating the array of lines.
    let count = 0;
    for (let i = csv.indexOf("\n"); i >= 0; i = csv.indexOf("\n", i + 1)) {
        check(++count <= 100001, "Too many CSV rows.");
    }
    check(csv.indexOf("\n") <= 4096 && count > 0, "Invalid CSV header.");
    const lines = csv.replace(/^\uFEFF/, "").split(/\r?\n/);
    if (lines.at(-1) === "") lines.pop();
    check(lines.length >= 3 && lines.length <= 100001, "Need 2 to 100000 consecutive frames.");
    const s = schema(lines[0], hz);
    if (raw) check(s.raw, "A bind comparison requires raw CPUStartQPC ticks.");
    const seconds = s.clock === "CPUStartTimeInSeconds";
    const frames = [];
    let app, pid, chain, previous;
    for (let i = 1; i < lines.length; i++) {
        const row = i + 1;
        const line = lines[i];
        check(line.length <= 4096 && !/["\u0000-\u001f\ufffd]/.test(line), "Use an unedited console CSV.", row);
        const fields = line.split(",");
        check(fields.length === s.ids.size, "Wrong field count.", row);
        const get = name => fields[s.ids.get(name)];
        if (i === 1) {
            app = get("Application");
            pid = get("ProcessID");
            chain = get("SwapChainAddress");
            check(app.trim() && /^[1-9]\d{0,9}$/.test(pid) && /^0x[0-9a-f]{1,16}$/i.test(chain) && BigInt(chain) !== 0n,
                "Invalid application, process or swap chain.", row);
        }
        check(app === get("Application") && pid === get("ProcessID") && chain === get("SwapChainAddress"),
            "Mixed application, process or swap chain. Isolate one complete sequence.", row);
        check(get("FrameType") === "Application", "Generated, repeated or unknown frame type.", row);
        const time = number(get(s.interval), row);
        const duration = exactInterval(get(s.interval));
        const [cpuBusy, cpuWait, gpuTime, gpuBusy, gpuWait] = s.work.map(name => number(get(name), row));
        check(time > 0 && Math.abs(time - cpuBusy - cpuWait) < 0.002 && Math.abs(gpuTime - gpuBusy - gpuWait) < 0.002,
            "Inconsistent CPU or GPU intervals.", row);
        const display = get(s.display);
        const unseen = display === "NA";
        if (!unseen) number(display, row);
        const value = get(s.clock);
        if (s.raw) check(/^\d{1,20}$/.test(value), "Invalid QPC counter.", row);
        const now = s.raw ? BigInt(value) : number(value, row);
        if (s.raw) check(now <= 0xffff_ffff_ffff_ffffn, "QPC counter out of range.", row);
        if (previous !== undefined) {
            const elapsed = s.raw ? Number(now - previous) * 1000 / hz : (now - previous) * (seconds ? 1000 : 1);
            const tolerance = seconds ? 0.101 : 0.002;
            check(elapsed > 0 && Math.abs(elapsed - frames.at(-1).time) <= tolerance,
                "Gap, duplicate or clock mismatch. Check frequency and original row order.", row);
        }
        previous = now;
        frames.push({ tick: raw ? now : undefined, time, duration, cpuBusy, cpuWait, gpuBusy, gpuWait, tracked: gpuTime > 0, unseen });
    }
    return { frames, profile: s.interval, displayField: s.display, pid };
}

const round = x => Math.round(x * 10000) / 10000;
const sum = xs => xs.reduce((a, b) => a + b, 0);
const ordered = xs => xs.slice().sort((a, b) => a - b);
const quantile = (sorted, p) => round(sorted[Math.round((sorted.length - 1) * p)]);

// The parser limits metric fields to 32 characters. Keep the printed
// decimal through the final comparison, including repeating frame budgets.
// A 60 Hz mean can otherwise change sides with sample order or rounding.
const unit = 10n ** 30n;
function exactInterval(text) {
    const [whole, fraction = ""] = text.split(".");
    return BigInt(whole + fraction.padEnd(30, "0"));
}

function budget(sorted, target) {
    const fps = BigInt(target);
    const n = sorted.length;
    const limit = 1000n * unit;
    // All differences use (milliseconds * target) until the final report.
    const ratio = (top, bottom, scale) => Number((2n * top * scale + bottom) / (2n * bottom)) / Number(scale);
    const perFrame = v => ratio(v, unit * fps * BigInt(n), 1000000n);
    const positive = v => v > 0n ? v : 0n;
    const elapsed = sorted.reduce((total, v) => total + v, 0n) * fps;
    const deficit = positive(elapsed - BigInt(n) * limit);
    const tail = Math.ceil(n / 100);
    let excess = 0n, slow = 0n, hitches = 0n;
    let late = 0, hitchCount = 0, required = 0, close = 0;
    for (let i = n - 1; i >= 0; i--) {
        const delta = sorted[i] * fps - limit;
        if (delta >= -unit * fps / 10000n && delta <= unit * fps / 10000n) close++;
        if (delta <= 0n) continue;
        if (excess < deficit) required++;
        excess += delta;
        late++;
        if (i >= n - tail) slow += delta;
        if (sorted[i] >= 50n * unit) {
            hitches += delta;
            hitchCount++;
        }
    }
    const scenario = (count, saved) => ({
        selectedFrames: count,
        savedMsPerFrame: perFrame(saved),
        remainingMsPerFrame: perFrame(positive(deficit - saved)),
        stillShortAtReportedPrecision: saved < deficit,
    });
    return {
        targetFps: target,
        budgetMs: round(1000 / target),
        overBudgetFrames: late,
        meanShortAtReportedPrecision: deficit > 0n,
        withinRounding: close,
        requiredMeanReductionMs: perFrame(deficit),
        requiredTimeReductionPercent: ratio(100n * deficit, elapsed, 10000n),
        minimumFramesReducedToBudget: required,
        minimumPercentReducedToBudget: ratio(100n * BigInt(required), BigInt(n), 10000n),
        slowestOnePercentToBudget: scenario(tail, slow),
        hitches50MsToBudget: scenario(hitchCount, hitches),
    };
}

function work(frames) {
    const gpu = frames.filter(f => f.tracked);
    const summary = (rows, field) => {
        if (!rows.length) return null;
        const sorted = ordered(rows.map(f => f[field]));
        return { medianMs: quantile(sorted, 0.5), p95Ms: quantile(sorted, 0.95) };
    };
    return {
        count: frames.length, missingGpu: frames.length - gpu.length,
        cpuBusy: summary(frames, "cpuBusy"), cpuWait: summary(frames, "cpuWait"),
        gpuBusy: summary(gpu, "gpuBusy"), gpuWait: summary(gpu, "gpuWait"),
    };
}

export function reportWithBinds(csv, log) {
    return correlate(log, hz => read(csv, hz, true), message => { throw new CaptureError(message); });
}

export function report(csv, hz) {
    const { frames, profile, displayField } = read(csv, hz);
    const n = frames.length;
    const times = frames.map(f => f.time);
    const durations = frames.map(f => f.duration).sort((a, b) => a < b ? -1 : a > b ? 1 : 0);
    const elapsed = Number(durations.reduce((a, b) => a + b, 0n)) / Number(unit);
    const sorted = ordered(times);
    const goal60 = budget(durations, 60);
    const tail = sorted.slice(-Math.ceil(n / 100));
    const changes = ordered(times.slice(1).map((t, i) => Math.abs(t - times[i])));
    const jumps = changes.filter(x => x > 10).length;
    const over = f => f.duration * 60n > 1000n * unit;
    const late = frames.filter(over);
    const busy = { cpuOnly: 0, gpuOnly: 0, both: 0, neither: 0, unknownGpu: 0 };
    for (const f of late) {
        if (!f.tracked) { busy.unknownGpu++; continue; }
        const cpu = f.cpuBusy * 60 > 1000;
        const gpu = f.gpuBusy * 60 > 1000;
        if (cpu && gpu) busy.both++;
        else if (cpu) busy.cpuOnly++;
        else if (gpu) busy.gpuOnly++;
        else busy.neither++;
    }
    const worst = times.indexOf(sorted.at(-1));
    const start = Math.max(0, worst - 1);
    return {
        diagnosticOnly: true,
        frameType: "Application label only. Verify frame generation independently.",
        profile, frames: n, elapsedMs: round(elapsed),
        applicationIntervalFps: round(1000 * n / elapsed),
        slowestOnePercentFps: round(1000 * tail.length / sum(tail)), tailFrames: tail.length,
        medianMs: quantile(sorted, 0.5), p95Ms: quantile(sorted, 0.95),
        p99Ms: quantile(sorted, 0.99), worstMs: round(sorted.at(-1)),
        displaySamples: { metric: displayField, missing: frames.filter(f => f.unseen).length },
        withinRoundingOf60Budget: goal60.withinRounding,
        budgetScenarios: { fps45: budget(durations, 45), fps60: goal60 },
        over60Budget: late.length, over60Percent: round(100 * late.length / n),
        over30Budget: durations.filter(t => t * 30n > 1000n * unit).length,
        hitches50MsPerMinute: round(60000 * durations.filter(t => t >= 50n * unit).length / elapsed),
        hitches100MsPerMinute: round(60000 * durations.filter(t => t >= 100n * unit).length / elapsed),
        pacing: { pairs: changes.length, over10Ms: jumps, over10Percent: round(100 * jumps / changes.length),
            medianChangeMs: quantile(changes, 0.5), p95ChangeMs: quantile(changes, 0.95) },
        busyOverBudgetOnLateFrames: busy,
        all: work(frames), late: work(late), onBudget: work(frames.filter(f => !over(f))),
        worstAndNeighbours: frames.slice(start, worst + 2).map((f, i) => ({
            csvRow: start + i + 2, frameMs: f.time, cpuBusyMs: f.cpuBusy, cpuWaitMs: f.cpuWait,
            gpuBusyMs: f.tracked ? f.gpuBusy : null, gpuWaitMs: f.tracked ? f.gpuWait : null,
            missingDisplayMetric: f.unseen,
        })),
    };
}
