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

export const names = Object.freeze(groups.flatMap(([, active, fallback]) => [...active, ...fallback]));
const valid = new Set(names);
const limit = (1n << 64n) - 1n;
const target = "larp_gpu::trial_counts: ";
const tag = "VODKA trials";
const dropped = "[logging: dropped ";
const maximum = 1024 * 1024;

export class TrialError extends Error {}

function fail(message) {
    throw new TrialError(message);
}

function describe(values) {
    const work = [];
    const fallback = [];
    const unseen = [];
    for (const [key, active, other] of groups) {
        const hit = active.some(name => values[name] > 0n);
        const missed = other.some(name => values[name] > 0n);
        if (hit) work.push(key);
        if (missed) fallback.push(key);
        if (!hit && !missed) unseen.push(key);
    }
    const rows = values.RT_INDEX_ROWS + values.RT_POSITION_ROWS;
    const counts = Object.fromEntries(names.map(name => [name, values[name].toString()]));
    return { work, fallback, unseen, indirectUploadBytes: (rows * 48n).toString(), counts };
}

// One process per input. Process individual lines so unrelated diagnostics
// are never copied into the report or reported back on a parsing error.
export function reader() {
    let phase, first, last;
    let samples = 0;
    let pending = "";
    function line(raw) {
        if (raw.length > maximum || raw.includes("\0")) fail("Invalid diagnostic line.");
        if (raw.includes(dropped)) fail("The logger dropped events. Repeat the diagnostic.");
        const at = raw.indexOf(tag);
        if (at === -1 && !raw.includes(target)) return;
        const prefix = raw.slice(0, at);
        if (at < 0 || !prefix.endsWith(target) || !/(?:^|\s)INFO\s/.test(prefix)) {
            fail("Unexpected trial record source.");
        }
        const parts = raw.slice(at).split(" ");
        if (parts.length !== names.length + 5 || parts[1] !== "trials" || parts[2] !== "v1" ||
            !/^phase=(play|prepare)$/.test(parts[3]) || parts[4] !== "sample=" + (samples + 1)) {
            fail("Expected consecutive complete v1 trial records from sample one.");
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
        phase = scope;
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
            const delta = samples < 2 ? null :
                describe(Object.fromEntries(names.map(name => [name, last[name] - first[name]])));
            return {
                format: "vodka-trials-v1", phase, samples,
                scored: false, hardwareVerified: false,
                cumulative: describe(last), afterFirstSample: delta,
            };
        },
    };
}
