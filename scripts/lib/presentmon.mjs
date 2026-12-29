// Offline PresentMon 2.6.1 diagnostics. Never echo process names, identifiers,
// swap-chain addresses, absolute timestamps, file names or raw CSV rows.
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

function read(csv, hz) {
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
        const [cpuBusy, cpuWait, gpuTime, gpuBusy, gpuWait] = s.work.map(name => number(get(name), row));
        check(time > 0 && Math.abs(time - cpuBusy - cpuWait) < 0.002 && Math.abs(gpuTime - gpuBusy - gpuWait) < 0.002,
            "Inconsistent CPU or GPU intervals.", row);
        const display = get(s.display);
        const unseen = display === "NA";
        if (!unseen) number(display, row);
        const value = get(s.clock);
        if (s.raw) check(/^\d{1,20}$/.test(value), "Invalid QPC counter.", row);
        const now = s.raw ? BigInt(value) : number(value, row);
        if (previous !== undefined) {
            const elapsed = s.raw ? Number(now - previous) * 1000 / hz : (now - previous) * (seconds ? 1000 : 1);
            const tolerance = seconds ? 0.101 : 0.002;
            check(elapsed > 0 && Math.abs(elapsed - frames.at(-1).time) <= tolerance,
                "Gap, duplicate or clock mismatch. Check frequency and original row order.", row);
        }
        previous = now;
        frames.push({ time, cpuBusy, cpuWait, gpuBusy, gpuWait, tracked: gpuTime > 0, unseen });
    }
    return { frames, profile: s.interval, displayField: s.display };
}

const round = x => Math.round(x * 10000) / 10000;
const sum = xs => xs.reduce((a, b) => a + b, 0);
const ordered = xs => xs.slice().sort((a, b) => a - b);
const quantile = (sorted, p) => round(sorted[Math.round((sorted.length - 1) * p)]);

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

export function report(csv, hz) {
    const { frames, profile, displayField } = read(csv, hz);
    const n = frames.length;
    const times = frames.map(f => f.time);
    const elapsed = sum(times);
    const sorted = ordered(times);
    const tail = sorted.slice(-Math.ceil(n / 100));
    const changes = ordered(times.slice(1).map((t, i) => Math.abs(t - times[i])));
    const jumps = changes.filter(x => x > 10).length;
    const over = f => f.time * 60 > 1000;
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
        withinRoundingOf60Budget: times.filter(t => Math.abs(t - 1000 / 60) <= 0.0001).length,
        over60Budget: late.length, over60Percent: round(100 * late.length / n),
        over30Budget: times.filter(t => t * 30 > 1000).length,
        hitches50MsPerMinute: round(60000 * times.filter(t => t >= 50).length / elapsed),
        hitches100MsPerMinute: round(60000 * times.filter(t => t >= 100).length / elapsed),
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
