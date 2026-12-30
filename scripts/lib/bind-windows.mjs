// Correlate private diagnostic windows using full-width performance-counter
// ticks. Never expose names, process or session IDs, ticks or source lines.
const source = "larp_gpu::trial_counts::bind_windows: VODKA bind window v1 ";
const open = /^open origin=(\d+) pid=(\d+) hz=(\d+) limit=(\d+)$/;
const check = /^play origin=(\d+) end=(\d+) events=(\d+)$/;
const sample = /^event origin=(\d+) n=(\d+) start=(\d+) enter=(\d+) leave=(\d+) stop=(\d+) kind=(compute|graphics) class=(first|concurrent_first|repeat) variant=(true|false) primed=(true|false) guard=(none|ready|busy_done|busy_first) us=(\d+)$/;
const stamp = /^ *(?:\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,9})?Z +)?INFO +$/;
const maximum = (1n << 63n) - 1n;
const maxEvents = 65536;

function parse(log, fail) {
    if (typeof log !== "string" || !log.endsWith("\n") || log.includes("\0") || log.length > 64 * 1024 * 1024) {
        fail("Use one completed UTF-8 bind trace up to 64 MiB.");
    }
    function integer(value, min = 1n, max = maximum) {
        if (!/^(?:0|[1-9]\d{0,19})$/.test(value)) fail("Invalid bind counter.");
        const n = BigInt(value);
        if (n < min || n > max) fail("Bind counter out of range.");
        return n;
    }
    let session, last, row = 0, at = 0;
    const events = [], ids = new Set();
    while (at < log.length) {
        const end = log.indexOf("\n", at);
        if (++row > 1000000 || end < at || end - at > 1048576) fail("Invalid bind trace size.");
        const raw = log.slice(at, end);
        at = end + 1;
        // A lost event and its checkpoint can leave an apparently valid
        // prefix. The process-wide logger notice applies to this entire run.
        if (raw.includes("[logging: dropped ")) fail("The logger dropped events. Repeat the diagnostic.");
        if (!raw.includes("bind_windows") && !raw.includes("VODKA bind window")) continue;
        const line = raw.replace(/\r$/, "").replace(/\x1b\[[0-9;]*m/g, "");
        const pos = line.indexOf(source);
        if (pos < 0 || !stamp.test(line.slice(0, pos)) || line.length > 1024) {
            fail("Invalid bind trace source or version.");
        }
        const data = line.slice(pos + source.length);
        const h = open.exec(data);
        if (h) {
            if (session) fail("Use exactly one process log.");
            session = {
                origin: integer(h[1]), pid: integer(h[2], 1n, 4294967295n),
                hz: integer(h[3], 1n, 9007199254740991n), limit: integer(h[4], 1n, 9007199254740991n),
            };
            continue;
        }
        if (!session) fail("Missing bind clock header.");
        const c = check.exec(data);
        if (c) {
            const tick = integer(c[2]), count = Number(integer(c[3], 0n, BigInt(maxEvents)));
            if (integer(c[1]) !== session.origin || tick < session.origin || (last && (tick < last.tick || count < last.count))) {
                fail("Inconsistent bind checkpoint.");
            }
            last = { tick, count };
            continue;
        }
        const m = sample.exec(data);
        if (!m || integer(m[1]) !== session.origin) fail("Invalid or mixed bind events.");
        const n = Number(integer(m[2], 1n, BigInt(maxEvents)));
        if (ids.has(n)) fail("Duplicate bind event.");
        ids.add(n);
        const start = integer(m[3]), enter = integer(m[4]), leave = integer(m[5]), stop = integer(m[6]);
        const us = integer(m[12], session.limit, 9007199254740991n);
        if (start + 1n < session.origin || start > enter || enter > leave || leave > stop ||
            (stop - start) * 1000000n > (us + 1n) * session.hz + 2000000n || (m[9] === "true" && m[10] === "true")) {
            fail("Inconsistent bind window or threshold.");
        }
        events.push({ n, start, enter, leave, stop, compute: m[7] === "compute",
            first: m[8] === "first", repeat: m[8] === "repeat", variant: m[9] === "true",
            primed: m[10] === "true", busy: m[11].startsWith("busy_") });
    }
    if (!session || !last) fail("Missing bind header or completed play checkpoint.");
    if (last.count > ids.size || events.some(e => e.n > ids.size)) fail("Incomplete bind sequence.");
    return { ...session, last, events };
}

// Sweep the event boundaries once. The active counts may be larger than
// one, but a tick contributes at most once to each union. Include a
// one-tick margin for ambiguous ordering across Windows threads.
const OUTER = 0, API = 1, NARROW = 2, WIDE = 3, WAIT = 4, FIRST = 5, REPEAT = 6, COMPUTE = 7;
const COLD = 8, VARIANT = 9;
const countKinds = 10;
const compare = (x, y) => x < y ? -1 : x > y ? 1 : 0;

function intersect(session, frames, fail) {
    const first = frames[0].tick, last = frames.at(-1).tick;
    if (session.origin > first || session.last.tick <= last + 1n) {
        fail("The trace must span the entire raw capture with a later play checkpoint.");
    }
    const points = [], bins = { total: 0, first: 0, repeat: 0, concurrent: 0,
        compute: 0, variants: 0, prewarmed: 0, contended: 0 };
    function interval(start, end, kind) {
        if (end <= first || start >= last || end <= start) return;
        points.push([start < first ? first : start, kind, 1], [end > last ? last : end, kind, -1]);
    }
    for (const e of session.events) {
        if (e.stop + 1n <= first || e.start - 1n >= last) continue;
        if (e.n > session.last.count || e.stop > session.last.tick + 1n) {
            fail("Wait for a complete play checkpoint after the last overlapping call.");
        }
        interval(e.start - 1n, e.stop + 1n, WIDE);
        interval(e.start + 1n, e.stop - 1n, NARROW);
        if (e.stop <= first || e.start >= last || e.start === e.stop) continue;
        interval(e.start, e.stop, OUTER);
        interval(e.enter, e.leave, API);
        if (e.busy) interval(e.start, e.enter, WAIT);
        if (e.first) interval(e.enter, e.leave, FIRST);
        if (e.first && !e.variant && !e.primed) interval(e.enter, e.leave, COLD);
        if (e.variant) interval(e.enter, e.leave, VARIANT);
        if (e.repeat) interval(e.enter, e.leave, REPEAT);
        if (e.compute) interval(e.enter, e.leave, COMPUTE);
        bins.total++;
        bins[e.first ? "first" : e.repeat ? "repeat" : "concurrent"]++;
        bins.compute += +e.compute;
        bins.variants += +e.variant;
        bins.prewarmed += +e.primed;
        bins.contended += +e.busy;
    }
    points.sort((a, b) => compare(a[0], b[0]));
    const active = Array(countKinds).fill(0), rows = [];
    let event = 0, now = first;
    for (let i = 1; i < frames.length; i++) {
        const end = frames[i].tick;
        const row = { number: i + 1, ticks: end - now, union: Array(countKinds).fill(0n), concurrent: 0n };
        while (now < end) {
            while (event < points.length && points[event][0] === now) {
                const [, key, delta] = points[event++];
                active[key] += delta;
            }
            const stop = event < points.length && points[event][0] < end ? points[event][0] : end;
            const elapsed = stop - now;
            if (elapsed <= 0n) fail("Invalid capture interval.");
            for (let j = 0; j < countKinds; j++) {
                if (active[j] > 0) row.union[j] += elapsed;
            }
            if (active[OUTER] > 1) row.concurrent += elapsed;
            now = stop;
        }
        rows.push(row);
    }
    return { rows, bins };
}

function summary(rows, hz) {
    const totals = Array(countKinds).fill(0n);
    let affected = 0, uncertain = 0, parallel = 0n, time = 0n;
    for (const { ticks, union, concurrent } of rows) {
        time += ticks;
        if (union[OUTER] > 0n) affected++;
        if (union[NARROW] === 0n && union[WIDE] > 0n) uncertain++;
        parallel += concurrent;
        for (let j = 0; j < countKinds; j++) totals[j] += union[j];
    }
    const ms = ticks => Number((ticks * 1000000000n + hz / 2n) / hz) / 1000000;
    return {
        frames: rows.length, affected, uncertain, elapsedMs: ms(time),
        overlapMs: ms(totals[OUTER]), lowerMs: ms(totals[NARROW]), upperMs: ms(totals[WIDE]),
        simultaneousMs: ms(parallel), insideApiMs: ms(totals[API]),
        outsideAllApisMs: ms(totals[OUTER] - totals[API]), contendedBeforeApiMs: ms(totals[WAIT]),
        unprimedBaseFirstMs: ms(totals[COLD]), variantApiMs: ms(totals[VARIANT]),
        firstApiMs: ms(totals[FIRST]), repeatApiMs: ms(totals[REPEAT]), computeApiMs: ms(totals[COMPUTE]),
    };
}

function goal(rows, hz, fps) {
    const rate = BigInt(fps);
    const late = rows.filter(row => row.ticks * rate > hz);
    let withoutObservedBind = 0, stillLateRemovingAllOverlap = 0, stillLateRemovingApi = 0;
    for (const row of late) {
        if (row.union[WIDE] === 0n) withoutObservedBind++;
        if ((row.ticks - row.union[WIDE]) * rate > hz) stillLateRemovingAllOverlap++;
        if ((row.ticks - row.union[API]) * rate > hz) stillLateRemovingApi++;
    }
    return { ...summary(late, hz), withoutObservedBind, stillLateRemovingAllOverlap, stillLateRemovingApi };
}

// The caller provides an already validated single-chain capture on the
// raw counter clock. No interpolation of the final CSV row is needed.
export function correlate(log, readFrames, fail) {
    const session = parse(log, fail);
    const { frames, pid } = readFrames(Number(session.hz));
    if (BigInt(pid) !== session.pid) fail("Process does not match the bind trace.");
    const { rows, bins } = intersect(session, frames, fail);
    const sorted = rows.slice().sort((a, b) => compare(b.ticks, a.ticks));
    const hz = session.hz;
    return {
        diagnosticOnly: true, hardwareVerified: false, scored: false,
        basis: "Application frame starts. Recorded overlap cannot establish a stall or an FPS gain.",
        omittedFinalRow: true, thresholdUs: Number(session.limit), calls: bins,
        all: summary(rows, hz), late45: goal(rows, hz, 45), late60: goal(rows, hz, 60),
        slowestOnePercent: summary(sorted.slice(0, Math.ceil(rows.length / 100)), hz),
        worst: { csvRow: sorted[0].number, ...summary([sorted[0]], hz) },
    };
}
