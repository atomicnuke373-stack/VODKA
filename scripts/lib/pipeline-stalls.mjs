// Parse the textual SetPipelineState records emitted by State::bind.
// The output controls a startup experiment. Never infer GPU time or FPS.
export const MAX_KEYS = 512;
export const MIN_US = 500;
const maxRuns = 16;
const maxKeysPerRun = 131072;
const marker = /(?:^|\s)PSO bind: SetPipelineState(?:\s|$)/;
const color = /\x1b\[[0-9;]*m/g;
const field = /(?:^|\s)(elapsed_us|api_us|bind|kind|prewarmed|variant|blob|guard|guard_us|guard_slots)=("[^"\r\n]*"|[^\s"]+)(?=\s|$)/g;
const blob = /^[0-9a-f]{32}$/;

function duration(value) {
    if (!/^(0|[1-9]\d*)$/.test(value)) throw new Error("Invalid bind duration.");
    const n = Number(value);
    if (!Number.isSafeInteger(n)) throw new Error("Bind duration is too large.");
    return n;
}

function readWait(row, line, elapsed, api) {
    const fields = ["guard", "guard_us", "guard_slots"];
    const given = fields.filter(key => key in row).length;
    const count = (line.match(/(?:^|\s)(?:guard|guard_us|guard_slots)=/g) ?? []).length;
    if (!given && !count) return null;
    if (given !== fields.length || count !== fields.length || api === null ||
        !["none", "ready", "busy_done", "busy_first"].includes(row.guard)) {
        throw new Error("Incomplete or invalid first-bind observation.");
    }
    if (!/^ *(?:\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,9})?Z +)?INFO +larp_gpu::draw: PSO bind: SetPipelineState /.test(line)) {
        throw new Error("Unexpected first-bind observation source.");
    }
    const us = duration(row.guard_us), slots = duration(row.guard_slots);
    if (us > elapsed - api || (row.guard === "none" ? slots !== 0 || us !== 0 : slots !== 64 && slots !== 4096 && slots !== 65536)) {
        throw new Error("Inconsistent first-bind observation.");
    }
    return { state: row.guard, us, slots };
}

function recordWait(group, sample) {
    const read = sample.wait;
    if (read === null) return;
    const result = group.guard ??= {
        stripes: 0, none: 0, ready: 0, busy_done: 0, busy_first: 0,
        acquisitionUs: 0, busyDoneUs: 0, busyFirstUs: 0, otherUs: 0,
    };
    if (read.slots) result.stripes = read.slots;
    result[read.state]++;
    result.acquisitionUs += read.us;
    if (read.state === "busy_first") result.busyFirstUs += read.us;
    if (read.state === "busy_done") result.busyDoneUs += read.us;
    result.otherUs += sample.elapsed - sample.api - read.us;
}

function event(line, training, first = false) {
    if (line.includes("[logging: dropped ")) throw new Error("This log has dropped events.");
    if (training && line.includes("PSO prebind:")) throw new Error("Use an unprimed control log.");
    if (!line.includes("SetPipelineState")) return null;
    line = line.replace(color, "");
    if (!marker.test(line)) return null;
    if (first && line.includes("\ufffd")) throw new Error("Unreadable first-use record.");
    // Do not silently ignore a malformed API field and rank its outer timer.
    const row = Object.create(null);
    for (const [, key, raw] of line.matchAll(field)) {
        if (key in row) throw new Error("Duplicate bind field.");
        row[key] = raw[0] === '"' ? raw.slice(1, -1) : raw;
    }
    if ((line.match(/(?:^|\s)api_us=/g)?.length ?? 0) !== Number("api_us" in row)) {
        throw new Error("Malformed API time.");
    }
    if ((line.match(/(?:^|\s)variant=/g)?.length ?? 0) !== Number("variant" in row)
        || ("variant" in row && !["true", "false"].includes(row.variant))) {
        throw new Error("Malformed variant flag.");
    }
    if (!blob.test(row.blob) || !["graphics", "compute"].includes(row.kind)
        || !["first", "concurrent_first", "repeat"].includes(row.bind)
        || !["true", "false"].includes(row.prewarmed)) {
        throw new Error("Incomplete or invalid bind record.");
    }
    if (first && (line.match(/(?:^|\s)(?:elapsed_us|bind|kind|prewarmed|blob)=/g)?.length ?? 0) !== 5) {
        throw new Error("Ambiguous first-use record.");
    }
    const elapsed = duration(row.elapsed_us);
    const api = row.api_us === undefined ? null : duration(row.api_us);
    if (api !== null && api > elapsed) throw new Error("API time exceeds elapsed time.");
    const primed = row.prewarmed === "true";
    if (training && primed) throw new Error("Training needs unprimed control logs.");
    if (first && !("variant" in row)) throw new Error("First-use selection needs an explicit variant flag.");
    const variant = row.variant === "true";
    const wait = readWait(row, line, elapsed, api);
    return { key: row.blob, kind: row.kind, bind: row.bind, elapsed, api, primed, variant, wait };
}

// Keep only the trace format and observed lock count per log. A record
// below the reporting threshold can still prove that two runs were mixed.
const policies = new WeakMap();

function combine(prior, observed) {
    if (!prior) return observed;
    if (!observed) return prior;
    if (prior.format !== observed.format ||
        (prior.slots && observed.slots && prior.slots !== observed.slots)) {
        throw new Error("Use a single trace format and lock configuration.");
    }
    return prior.slots ? prior : observed;
}

function observe(totals, sample) {
    const format = sample.wait ? "guard" : sample.api === null ? "elapsed" : "api";
    const observed = { format, slots: sample.wait?.slots ?? 0 };
    policies.set(totals, combine(policies.get(totals), observed));
}

export function parseBind(line) {
    return candidate(event(line, true));
}

function candidate(sample) {
    if (!sample || sample.variant || sample.kind !== "graphics" || sample.bind === "concurrent_first") return null;
    const us = sample.api ?? sample.elapsed;
    return us < MIN_US ? null : { key: sample.key, us };
}

// For separate, unscored diagnostic walks. Count recorded slow outer calls
// even when the API finished quickly. The difference includes scheduling
// and guard overhead and cannot establish either pure lock wait or GPU time.
export function addTiming(groups, line) {
    const sample = event(line, false);
    if (!sample) return false;
    if (sample.api === null) throw new Error("Timing reports require api_us on every bind.");
    observe(groups, sample);
    if (sample.elapsed < MIN_US) return false;
    const label = sample.kind + "." + (sample.variant ? "variant" : sample.bind);
    const group = groups.get(label) ?? {
        calls: 0, prewarmed: 0, slowApi: 0, slowOuterOnly: 0,
        elapsedUs: 0, apiUs: 0, outsideApiUs: 0,
    };
    if (!Number.isSafeInteger(group.elapsedUs + sample.elapsed)) throw new Error("Timing total is too large.");
    recordWait(group, sample);
    group.calls++;
    if (sample.primed) group.prewarmed++;
    if (sample.api >= MIN_US) group.slowApi++;
    else group.slowOuterOnly++;
    group.elapsedUs += sample.elapsed;
    group.apiUs += sample.api;
    group.outsideApiUs += sample.elapsed - sample.api;
    groups.set(label, group);
    return true;
}

export function addBind(totals, line) {
    const eventRow = event(line, true);
    if (eventRow) observe(totals, eventRow);
    const sample = candidate(eventRow);
    if (!sample) return false;
    const total = (totals.get(sample.key) ?? 0) + sample.us;
    if (!Number.isSafeInteger(total)) throw new Error("Per-run duration is too large.");
    totals.set(sample.key, total);
    if (totals.size > maxKeysPerRun) throw new Error("Too many pipeline names in one log.");
    return true;
}

// One selected slot warms at most one host object. Rank one measured
// driver call per description per session, without accumulating repeats
// or time spent waiting behind another worker.
export function isTrainingBind(collect, line) {
    return (collect === addFirst || collect === addListBind) && line.includes("SetPipelineState") &&
        line.replace(color, "").includes("PSO bind: SetPipelineState");
}

export function addFirst(totals, line) {
    return collectFirst(totals, event(line, true, true));
}

// List type and shader type are independent. Even an unranked base
// repeat can tell us a compute PSO has been used on both list types.
const listEvidence = new WeakMap();

export function addListBind(totals, line) {
    const sample = event(line, true, true);
    if (!sample) return false;
    const raw = line.replace(color, "");
    const fields = raw.match(/(?:^|\s)command_list=/g);
    const list = /(?:^|\s)command_list=(?:"(direct|compute)"|(direct|compute))(?=\s|$)/.exec(raw);
    if (fields?.length !== 1 || !list) throw new Error("Expected one explicit host command list per bind.");
    const async = (list[1] ?? list[2]) === "compute";
    if (async && sample.kind !== "compute") throw new Error("Graphics bind on a compute list.");
    const added = collectFirst(totals, sample);
    if (!sample.variant) {
        let evidence = listEvidence.get(totals);
        if (!evidence) listEvidence.set(totals, evidence = new Map());
        const key = (sample.kind === "compute" ? "c" : "g") + sample.key;
        evidence.set(key, (evidence.get(key) ?? 0) | (async ? 2 : 1));
        if (evidence.size > maxKeysPerRun) throw new Error("Too many command list keys.");
    }
    return added;
}

function collectFirst(totals, sample) {
    if (!sample) return false;
    if (!sample.wait || sample.api === null) throw new Error("First-use selection needs current guard and API timings.");
    observe(totals, sample);
    if (sample.variant || sample.bind !== "first" || sample.api < MIN_US ||
        !["ready", "busy_first"].includes(sample.wait.state)) return false;
    const key = (sample.kind === "compute" ? "c" : "g") + sample.key;
    totals.set(key, Math.max(totals.get(key) ?? 0, sample.api));
    if (totals.size > maxKeysPerRun) throw new Error("Too many pipeline names in one log.");
    return true;
}

export function selectFirstKeys(runs, limit = 128) {
    return ranked(runs, limit, true);
}

export function selectListKeys(runs, limit = 128) {
    return ranked(runs, limit, true, true);
}

export function selectKeys(runs, limit = 128) {
    return ranked(runs, limit, false);
}

function ranked(runs, limit, first, lists = false) {
    const name = first ? /^[gc][0-9a-f]{32}$/ : blob;
    if (!Number.isInteger(limit) || limit < 1 || limit > MAX_KEYS) {
        throw new Error("Expected a limit from 1 through 512.");
    }
    if (runs.length < 2 || runs.length > maxRuns || new Set(runs.map(r => r.id)).size !== runs.length) {
        throw new Error("Use two to sixteen different control logs.");
    }
    const seen = new Map();
    let policy;
    for (const { id, totals } of runs) {
        if (typeof id !== "string" || !id || !(totals instanceof Map) || !totals.size) {
            throw new Error("A control log contains no eligible stalls.");
        }
        policy = combine(policy, policies.get(totals));
        for (const [key, value] of totals) {
            if (typeof key !== "string" || !name.test(key) || !Number.isSafeInteger(value) || value < MIN_US) {
                throw new Error("Invalid per-run total.");
            }
            if (!seen.has(key)) seen.set(key, []);
            seen.get(key).push(value);
        }
    }
    // At least two sessions and at least half the runs. Break ties with
    // the lower median of the observed per-run totals, then stable key order.
    const need = Math.max(2, Math.ceil(runs.length / 2));
    const commands = new Map();
    if (lists) {
        for (const { totals } of runs) {
            const evidence = listEvidence.get(totals);
            if (!evidence || [...totals.keys()].some(key => !evidence.has(key))) {
                throw new Error("Command list evidence missing for a selected pipeline.");
            }
            for (const [key, mask] of evidence) {
                if (seen.has(key)) commands.set(key, (commands.get(key) ?? 0) | mask);
            }
        }
    }
    let ambiguous = 0;
    const ranks = [];
    for (const [key, times] of seen) {
        if (times.length < need) continue;
        if (lists && commands.get(key) === 3) {
            ambiguous++;
            continue;
        }
        times.sort((a, b) => a - b);
        ranks.push({ key, runs: times.length, lowerMedianUs: times[(times.length - 1) >> 1] });
    }
    ranks.sort((a, b) => b.runs - a.runs || b.lowerMedianUs - a.lowerMedianUs
        || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
    if (!ranks.length) throw new Error(first ? "No repeated first-use stalls met the selection rule." :
        "No repeated graphics stalls met the selection rule.");
    const selected = ranks.slice(0, limit);
    if (lists) {
        const routed = selected.map(row => ({
            ...row,
            key: commands.get(row.key) === 2 ? "a" + row.key.slice(1) : row.key,
        }));
        const computeLists = routed.filter(r => r.key[0] === "a").length;
        if (!computeLists) throw new Error("No recurring compute-list stall within the selected limit.");
        return {
            sessions: runs.length, observed: seen.size, recurring: ranks.length, ambiguous,
            computeLists, selected: routed,
            control: "first:" + selected.map(r => r.key).join(","),
            value: "lists:" + routed.map(r => r.key).join(","),
        };
    }
    return {
        sessions: runs.length, observed: seen.size, recurring: ranks.length, selected,
        value: (first ? "first:" : "keys:") + selected.map(r => r.key).join(","),
    };
}
