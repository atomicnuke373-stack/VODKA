// Input from the separate diagnostics build only. Never infer timing, image
// quality, adapter identity or a selected policy from a counter.
const groups = [
    ["LARP_COPY_SLAB_SEARCH",
        ["SLAB_SEARCH", "SLAB_BOUND_SKIP"],
        []],
    ["LARP_COPY_SLAB_BATCH",
        ["CLEAR_GROUPS", "CLEAR_REGIONS"],
        ["CLEAR_UNSUPPORTED", "CLEAR_DECLINED"]],
    ["LARP_TIGHT_HASH_BUFFERS",
        ["HASH_TIGHT", "HASH_PADDING_BYTES"],
        ["HASH_UNSUPPORTED", "HASH_REFUSED"]],
    ["LARP_PIPELINE_BLOB_READ",
        ["BLOB_BORROW_BYTES"],
        ["BLOB_UNALIGNED"]],
    ["LARP_RT_DECODE_REUSE",
        ["RT_EXTRA_HITS", "RT_SPILL_HITS", "RT_COMPACT", "RT_REQUEST_REDUCTION"],
        []],
    ["LARP_RT_DECODE_DISPATCH",
        ["RT_INDEX_ROWS", "RT_POSITION_ROWS", "RT_GROUPS", "RT_DIRECT_PREFIX"],
        ["RT_REPLAY_ROWS", "RT_SMALL_GAP", "RT_ALLOC_REFUSED", "RT_NO_SIGNATURE"]],
    ["LARP_RT_INPUT_WRITES",
        ["RT_TRACKED", "RT_WORDS_AVOIDED", "RT_SRV_AVOIDED"],
        []],
    ["LARP_ROOT_CONSTANT_SCAN",
        ["ROOT_INDEX_HIT", "ROOT_GROUP_SCAN"],
        []],
    ["LARP_PSO_HOLD_REUSE",
        ["PSO_REMEMBERED", "PSO_PAIRED", "PSO_ROOT"],
        []],
    ["LARP_INFLATE_REUSE",
        ["INFLATE_INSERT", "INFLATE_SPARE", "INFLATE_EMPTY"],
        []],
    ["LARP_RESIDENCY_TRACKING",
        ["PAGING_ISSUED", "PAGING_PROBE_HIT", "PAGING_EARLY_RELEASE"],
        ["PAGING_FALLBACK", "PAGING_REFUSED"]],
    ["LARP_DETILE_GROUP",
        ["TILED_UPLOADS", "TILE_GROUPS_AVOIDED"],
        ["TILED_ROW_FALLBACK", "TILE_PASS_FALLBACK"]],
];

const partNames = ["TWO", "THREE", "FOUR", "FIVE", "SIX"];
const grouped = partNames.map(word => "SPLIT_GROUP_" + word);
const late = partNames.map(word => "SPLIT_LATE_" + word);
const expanded = [
    ...groups,
    ["LARP_CLAMP_SINGLE", ["CLAMP_SINGLE", "SPLIT_SCALAR"], [], ["CLAMP_CHECKED", "CLAMP_ELIGIBLE"]],
    ["LARP_SPLIT_COMMANDS", ["SPLIT_PACKED", ...grouped], late,
        ["SPLIT_ELIGIBLE", "SPLIT_PARTS", "SPLIT_PREFIX"]],
    ["LARP_RT_PREBUILD_MEMO", ["PREBUILD_PROJECT", "PREBUILD_AVOIDED_BYTES",
        "PREBUILD_KEY_NEW", "PREBUILD_KEY_REUSED"], ["PREBUILD_COPIES"]],
];

const currentGroups = expanded.map(([key, work, fallback, observed = []]) => {
    if (key === "LARP_RT_DECODE_REUSE") {
        // A pooled forecast can return before any GPU allocation changes.
        // Give it observation credit without asserting command activity.
        return [key,
            [...work, "RT_GUIDE_READ", "RT_GUIDE_WRITE", "RT_GUIDE_MISS", "RT_GUIDE_UNUSED"],
            [...fallback, "RT_GUIDE_EXTRA", "RT_GUIDE_REFUSED", "RT_POOL_BYPASS"],
            [...observed, "RT_POOL_READY", "RT_POOL_SHORT", "RT_POOL_READY_BYTES"]];
    }
    if (key === "LARP_RT_DECODE_DISPATCH") {
        return [key, work, fallback,
            [...observed, "RT_ARGUMENT_EARLIER_BYTES", "RT_ARGUMENT_ACTIVE_BYTES", "RT_ARGUMENT_GROW_BYTES"]];
    }
    return [key, work, fallback, observed];
});

export const names = Object.freeze(groups.flatMap(([, active, fallback]) => [...active, ...fallback]));
export const allNames = Object.freeze(expanded.flatMap(([, active, fallback, observed = []]) =>
    [...active, ...fallback, ...observed]));
export const recordingNames = Object.freeze([...allNames,
    "SCRATCH_SPARE_SMALL", "SCRATCH_SPARE_FULL", "SCRATCH_NEW_SMALL", "SCRATCH_NEW_FULL",
    "SCRATCH_FAILED_SMALL", "SCRATCH_FAILED_FULL",
    "RT_ARGUMENT_EARLIER_BYTES", "RT_ARGUMENT_ACTIVE_BYTES", "RT_ARGUMENT_GROW_BYTES",
    "RT_GUIDE_READ", "RT_GUIDE_WRITE", "RT_GUIDE_MISS", "RT_GUIDE_UNUSED",
    "RT_GUIDE_EXTRA", "RT_GUIDE_REFUSED",
    "RT_POOL_READY", "RT_POOL_SHORT", "RT_POOL_BYPASS", "RT_POOL_READY_BYTES",
]);
const transfers = [
    ["LARP_HEAP_SCATTER_GROUP",
        ["HEAP_PAGES", "HEAP_GROUPS", "HEAP_SAVED", "HEAP_INDEXED", "HEAP_SPLIT", "HEAP_BANDS"],
        ["HEAP_DECLINED"], ["HEAP_CONTROL"]],
    ["LARP_SNAPSHOT_RANGES", ["SNAP_LOCAL", "SNAP_SPILL"], [], ["SNAP_CHECK", "SNAP_MISMATCH"]],
    ["LARP_SNAPSHOT_RETURN", ["RETURN_BORROW", "RETURN_VIEW", "RETURN_JOIN", "RETURN_SPILL"],
        ["RETURN_REBUILD"], ["RETURN_CHECK", "RETURN_MISMATCH"]],
    ["LARP_SNAPSHOT_SCAN", ["SCAN_SMALL", "SCAN_PARTS"], [], ["SCAN_OWNERS", "SCAN_WAITS", "SCAN_CHECK", "SCAN_MISMATCH"]],
    ["LARP_SNAPSHOT_MERGE", ["MERGE_LAZY", "MERGE_ALLOC", "MERGE_ACCEPT", "MERGE_STREAM_BYTES"],
        ["MERGE_DECLINE"], ["MERGE_CHECK"]],
];
const transferGroups = [...currentGroups, ...transfers];
export const transferNames = Object.freeze([...recordingNames,
    ...transfers.flatMap(([, work, fallback, observations]) => [...work, ...fallback, ...observations]),
]);
const mismatches = ["SNAP_MISMATCH", "RETURN_MISMATCH", "SCAN_MISMATCH"];
// An error can arrive after the last complete sample. Fail closed on
// a reported comparison failure even if that counter never reached disk.
const invalidOutput = [
    "missing snapshot comparison result", "CPU snapshot gap mismatch", "snapshot comparison order mismatch", "snapshot wait range mismatch",
    "snapshot return group mismatch", "snapshot return span mismatch",
    "snapshot merge budget mismatch", "snapshot merge prefix mismatch",
    "snapshot merge output mismatch", "snapshot merge store mismatch",
];
const versions = new Map([
    ["v1", new Set(names)], ["v2", new Set(allNames)],
    ["v3", new Set(recordingNames)], ["v4", new Set(transferNames)],
]);
const limit = (1n << 64n) - 1n;
const target = "larp_gpu::trial_counts: ";
const tag = "VODKA trials";
const dropped = "[logging: dropped ";
const maximum = 1024 * 1024;

export class TrialError extends Error {}

function fail(message) {
    throw new TrialError(message);
}

// Every issued batch increments exactly one route bucket. Count only
// ExecuteIndirect and explicit root writes made by Batch::issue.
// The original split always writes the first base with hoisting off.
function splitCalls(values) {
    let control = 0n, commands = 0n, writes = 0n, fast = 0n, replay = 0n;
    for (const [index, key] of grouped.entries()) {
        const parts = BigInt(index + 2);
        const hits = values[key], misses = values[late[index]];
        const passes = parts <= 4n ? 1n : 2n;
        fast += hits;
        replay += misses;
        control += (hits + misses) * (parts * 2n + 1n);
        commands += passes * hits + (parts === 6n ? 8n : parts) * misses;
        writes += passes * hits + (parts + 1n) * misses;
    }
    return {
        grouped: String(fast), fallback: String(replay), originalCalls: String(control),
        indirectCalls: String(commands), rootWrites: String(writes),
        callsAvoided: String(control - commands - writes),
    };
}

// The original groups still describe rendering activity. Report the extra
// CPU and scratch observations separately. An unrelated scratch allocation
// must never count as execution of a decoder or as a frame-time result.
function recording(values) {
    const small = 256n * 1024n, full = 4n * 1024n * 1024n;
    const acquired = values.SCRATCH_NEW_SMALL * small + values.SCRATCH_NEW_FULL * full;
    const spare = values.SCRATCH_SPARE_SMALL * small + values.SCRATCH_SPARE_FULL * full;
    const slots = values.RT_GUIDE_READ + values.RT_GUIDE_WRITE;
    const skipped = values.RT_GUIDE_MISS + values.RT_GUIDE_UNUSED;
    return {
        scratch: {
            newBytes: String(acquired), reusedBytes: String(spare),
            totalAcquiredBytes: String(acquired + spare),
            newFullChunks: String(values.SCRATCH_NEW_FULL),
            reusedFullChunks: String(values.SCRATCH_SPARE_FULL),
            failedSmall: String(values.SCRATCH_FAILED_SMALL), failedFull: String(values.SCRATCH_FAILED_FULL),
        },
        arguments: {
            earlierBytes: String(values.RT_ARGUMENT_EARLIER_BYTES),
            activeBytes: String(values.RT_ARGUMENT_ACTIVE_BYTES),
            growthPolicyBytes: String(values.RT_ARGUMENT_GROW_BYTES),
        },
        overflow: {
            recordedSlots: String(slots), skippedReads: String(values.RT_GUIDE_MISS),
            skippedWrites: String(values.RT_GUIDE_UNUSED), coveredOperations: String(slots + skipped),
            ordinaryOperations: String(values.RT_GUIDE_EXTRA),
            refusedReservations: String(values.RT_GUIDE_REFUSED),
        },
        cpu: {
            ready: String(values.RT_POOL_READY), short: String(values.RT_POOL_SHORT),
            bypassed: String(values.RT_POOL_BYPASS),
            coveredRequestBytes: String(values.RT_POOL_READY_BYTES),
        },
    };
}

function describe(values, fields, extended) {
    const work = [];
    const fallback = [];
    const unseen = [];
    const observed = [];
    const definitions = fields === transferNames ? transferGroups :
        fields === recordingNames ? currentGroups : extended ? expanded : groups;
    for (const [key, active, other, checks = []] of definitions) {
        const hit = active.some(name => values[name] > 0n);
        const missed = other.some(name => values[name] > 0n);
        if (hit) work.push(key);
        if (missed) fallback.push(key);
        if (!hit && !missed) {
            if (checks.some(name => values[name] > 0n)) observed.push(key);
            else unseen.push(key);
        }
    }
    const rows = values.RT_INDEX_ROWS + values.RT_POSITION_ROWS;
    const counts = Object.fromEntries(fields.map(name => [name, values[name].toString()]));
    const totals = { work, fallback, unseen, indirectUploadBytes: (rows * 48n).toString(), counts };
    if (!extended) return totals;
    const report = { ...totals, observed, split: splitCalls(values) };
    if (fields === recordingNames || fields === transferNames) report.recording = recording(values);
    if (fields === transferNames) {
        // Preserve independently sampled totals. Never subtract allocations
        // across a sample boundary and present them as saved bytes.
        report.transfers = {
            groupsRecorded: counts.HEAP_GROUPS,
            groupsAvoided: counts.HEAP_SAVED,
            indexedPages: counts.HEAP_INDEXED,
            splitPages: counts.HEAP_SPLIT,
            bandPages: counts.HEAP_BANDS,
            protectedWaits: counts.SCAN_WAITS,
            deferredPageRequests: counts.MERGE_LAZY,
            temporaryPageBytes: String(values.MERGE_ALLOC * 65536n),
            budgetRefusals: counts.MERGE_DECLINE,
            streamedBytes: counts.MERGE_STREAM_BYTES,
        };
    }
    return report;
}

// The file logger uses the plain tracing timestamp, padded INFO and
// the exact module. Reject a quoted record or suffix of another target.
function origin(prefix) {
    if (!prefix.endsWith(target)) return false;
    const head = prefix.slice(0, -target.length);
    return /^ *(?:\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d{1,9})?Z +)?INFO +$/.test(head);
}

// Older writers put optional summaries on the same tracing target.
// Validate these lines against the preceding v1 sample. They do not
// contain route-by-size data, so leave them out of the totals.
const summaries = [
    ["Split dispatch selection ", ["eligible", "packed", "parts", "prefix", "grouped", "late"]],
    ["Indirect argument clamp selection ", ["checked", "eligible", "single"]],
];

function summary(raw, phase, samples, version, seen) {
    const at = raw.indexOf(target);
    if (at === -1 || version !== "v1" || !origin(raw.slice(0, at + target.length))) return false;
    const text = raw.slice(at + target.length);
    for (const [message, keys] of summaries) {
        if (!text.startsWith(message)) continue;
        const [scope, number, ...fields] = text.slice(message.length).split(" ");
        if (seen.has(message) || (scope !== "phase=" + phase && scope !== 'phase="' + phase + '"') ||
            number !== "sample=" + samples || fields.length !== keys.length) return false;
        for (const [index, key] of keys.entries()) {
            const prefix = key + "=";
            if (!fields[index].startsWith(prefix)) return false;
            const value = fields[index].slice(prefix.length);
            if (!/^(?:0|[1-9]\d{0,19})$/.test(value) || BigInt(value) > limit) return false;
        }
        seen.add(message);
        return true;
    }
    return false;
}

// One process per input. Process individual lines so unrelated diagnostics
// are never copied into the report or reported back on a parsing error.
export function reader() {
    let phase, first, last, version;
    const seen = new Set();
    let samples = 0;
    let pending = "";
    function line(raw) {
        if (raw.length > maximum || raw.includes("\0")) fail("Invalid diagnostic line.");
        if (raw.includes(dropped)) fail("The logger dropped events. Repeat the diagnostic.");
        if (invalidOutput.some(message => raw.includes(message))) fail("Snapshot comparison failed.");
        const at = raw.indexOf(tag);
        if (at === -1 && (!raw.includes(target) || summary(raw, phase, samples, version, seen))) return;
        const prefix = raw.slice(0, at);
        if (at < 0 || !origin(prefix)) {
            fail("Unexpected trial record source.");
        }
        const parts = raw.slice(at).split(" ");
        const valid = versions.get(parts[2]);
        if (!valid || (version && version !== parts[2]) ||
            parts.length !== valid.size + 5 || parts[1] !== "trials" ||
            !/^phase=(play|prepare)$/.test(parts[3]) || parts[4] !== "sample=" + (samples + 1)) {
            fail("Expected one version of consecutive complete trial records from sample one.");
        }
        const scope = parts[3].slice(6);
        if (phase && scope !== phase) fail("Use separate logs for preparation and play.");
        const current = Object.create(null);
        for (const field of parts.slice(5)) {
            const item = /^([A-Z_]+)=(0|[1-9]\d{0,19})$/.exec(field);
            if (!item || !valid.has(item[1]) || Object.hasOwn(current, item[1])) {
                fail("Unknown, repeated or malformed counter.");
            }
            const value = BigInt(item[2]);
            if (value > limit || (last && last[item[1]] > value)) {
                fail("Counter overflow or reset during the run.");
            }
            current[item[1]] = value;
        }
        if (parts[2] === "v4" && mismatches.some(key => current[key] !== 0n)) {
            fail("Snapshot comparison failed.");
        }
        phase = scope;
        version = parts[2];
        seen.clear();
        first ??= current;
        last = current;
        samples++;
    }
    return {
        feed(text) {
            let start = 0, end;
            while ((end = text.indexOf("\n", start)) !== -1) {
                const record = pending + text.slice(start, end);
                line(record.endsWith("\r") ? record.slice(0, -1) : record);
                pending = "";
                start = end + 1;
            }
            pending += text.slice(start);
            if (pending.length > maximum) fail("Diagnostic line too long.");
        },
        finish() {
            if (pending) fail("Wait for the whole log to be written.");
            if (!samples) fail("No complete trial samples. Use the separate diagnostics build.");
            const extended = version !== "v1";
            const fields = version === "v4" ? transferNames :
                version === "v3" ? recordingNames : extended ? allNames : names;
            const delta = samples < 2 ? null :
                describe(Object.fromEntries(fields.map(name => [name, last[name] - first[name]])), fields, extended);
            return {
                format: "vodka-trials-" + version, phase, samples,
                scored: false, hardwareVerified: false,
                cumulative: describe(last, fields, extended), afterFirstSample: delta,
            };
        },
    };
}
