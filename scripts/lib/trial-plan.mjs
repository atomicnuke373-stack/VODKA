// A description of manual comparisons. Never launch, time, set or persist anything.
// The first value is the initial comparison. Only the remaining literal
// values may be used as one-factor replacements in this group.
const settings = new Map([
    ["LARP_COPY_SLAB_RETURN", ["tracked", "hint", "cached"]],
    ["LARP_COPY_SLAB_SEARCH", ["bound", "rank", "rescue", "join"]],
    ["LARP_COPY_SLAB_BATCH", ["native"]],
    ["LARP_BARRIER_SEARCH", ["combined", "texture", "snapshot"]],
    ["LARP_SNAPSHOT_SCATTER", ["chunks", "mixed", "trimmed", "balanced", "quad", "pair", "vector"]],
    ["LARP_DIRECT_SLAB_FIT", ["compact", "index", "join", "hint", "small"]],
    ["LARP_TIGHT_HASH_BUFFERS", ["1"]],
    ["LARP_PIPELINE_BLOB_READ", ["borrow", "reuse", "striped", "combined"]],
    ["LARP_SPLIT_COMMANDS", ["combined", "short", "prefix"]],
    ["LARP_CLAMP_SINGLE", ["all", "split", "guarded"]],
    ["LARP_RT_DECODE_REUSE", ["compact", "indexed", "guided", "pooled", "spill", "adaptive", "direct"]],
    ["LARP_RT_DECODE_DISPATCH", ["both", "indices", "positions", "dense", "tail", "slack", "reuse", "guarded", "grow"]],
    ["LARP_RT_PREBUILD_MEMO", ["combined", "defer", "pooled", "1"]],
    ["LARP_HEAP_SCATTER_GROUP", ["mixed", "vector", "uniform", "bucket", "split", "fill", "bands"]],
    ["LARP_SNAPSHOT_MERGE", ["combined", "lazy", "bounded", "stream"]],
    ["LARP_SNAPSHOT_SCAN", ["slots", "fenced"]],
    ["LARP_SEND_AS_PREPARED_SEARCH", ["skip", "linear", "regions", "guarded", "regions_guarded"]],
    ["LARP_SNAPSHOT_RETURN", ["combined", "borrow", "join", "stream"]],
    ["LARP_SNAPSHOT_RANGES", ["bounds", "inline"]],
    ["LARP_RT_INSTANCE_TABLE", ["guarded", "adaptive", "combined", "recent", "arrays"]],
    ["LARP_RT_INSTANCE_SEARCH", ["three", "two", "wide", "pivot", "pivot_pair"]],
    ["LARP_RT_INPUT_WRITES", ["span", "changed", "word"]],
    ["LARP_RT_TRIANGLE_COPIES", ["pairs", "shared", "quads", "tiles"]],
    ["LARP_RT_PACKED_READS", ["blocks", "words"]],
    ["LARP_RT_POSITION_READS", ["adjacent", "striped"]],
    ["LARP_RT_BUILD_ORDER", ["combined", "inline", "runs", "borrow", "scratch"]],
    ["LARP_CARD_REFRESH_SEARCH", ["owner", "resume"]],
    ["LARP_ROOT_CONSTANT_SCAN", ["both", "index", "groups"]],
    ["LARP_PSO_HOLD_REUSE", ["fused", "combined", "paired", "roots", "repeat", "eager"]],
    ["LARP_INFLATE_REUSE", ["workers", "workers64", "both", "entries", "spares", "scratch", "combined"]],
    ["LARP_RESIDENCY_TRACKING", ["combined", "drain", "split", "timeline", "probe"]],
    ["LARP_DETILE_GROUP", ["combined", "format", "tile", "words"]],
    ["LARP_THIN_LARGEST_FIRST", ["reuse", "combined", "lookup", "rank"]],
    ["LARP_CBV_SCRATCH_REUSE", ["index", "index_local", "index_repeat", "window", "window_local", "window_repeat",
        "checked", "local", "repeat", "1"]],
    ["LARP_PSO_BIND_HANDOFF", ["spread", "wide", "1", "0"]],
    ["LARP_RT_TRANSIENT_POOL", ["combined", "locks", "sample", "empty", "borrow"]],
    ["LARP_BUFFER_HEAP_SEARCH", ["combined", "search", "bounds", "prefix", "refill"]],
    ["LARP_INFLATE_PEERS", ["recover", "ready", "fresh", "standard"]],
    ["LARP_ROOT_LOOKUP", ["combined", "scratch", "probe"]],
    ["LARP_TEXTURE_INFO_REUSE", ["combined", "local", "rolling"]],
    ["LARP_TEXTURE_BUDGET_READS", ["masked", "combined", "exact", "audit", "totals", "pages"]],
    ["LARP_COMPACT_LOOKUP", ["combined", "buckets", "recent"]],
    ["LARP_MIP_FOOTPRINTS", ["combined", "exact", "layers"]],
    ["LARP_MIP_RECORDS", ["combined", "compact", "reuse", "scan", "bands"]],
    ["LARP_UPLOAD_HOLDS", ["staged", "combined", "busy", "refs", "small", "move", "widths"]],
]);

export class PlanError extends Error {}

const scatter = "LARP_HEAP_SCATTER_GROUP";
const bins = "LARP_COPY_SLAB_BINS";
const control = "LARP_HEAP_SCATTER";
const logs = "LARP_LOG_TRIAL_COUNTS";
const placement = "LARP_DIRECT_SLAB_FIT";
const direct = "LARP_FED_DIRECT";
const handoff = "LARP_PSO_BIND_HANDOFF";
const workers = new Set(["LARP_THIN_LARGEST_FIRST", "LARP_CBV_SCRATCH_REUSE", handoff, "LARP_RT_TRANSIENT_POOL", "LARP_BUFFER_HEAP_SEARCH", "LARP_INFLATE_PEERS", "LARP_ROOT_LOOKUP", "LARP_TEXTURE_INFO_REUSE", "LARP_TEXTURE_BUDGET_READS", "LARP_COMPACT_LOOKUP", "LARP_MIP_FOOTPRINTS", "LARP_MIP_RECORDS", "LARP_UPLOAD_HOLDS"]);
const legacy = ["VODKA_TEST_JOINT", "VODKA_TEST_RT_DECODE_PACK", "VODKA_TEST_RT_DECODE_COUNTS",
    "VODKA_TEST_SLAB_INDEX", "VODKA_TEST_NATIVE_BANDS", "VODKA_TEST_UPLOAD_SEARCH",
    "LARP_PSO_PREBIND", "LARP_PSO_BIND_TRACE_US", "LARP_THIN_TRACE_MS"];

// Preserve the initial settings of the earlier four comparisons.
function initial(key, complete) {
    if (key === "LARP_PSO_HOLD_REUSE" && !complete) return "combined";
    if (key === "LARP_INFLATE_REUSE" && !complete) return "both";
    if (key === "LARP_DETILE_GROUP" && !complete) return "format";
    if (key === "LARP_SNAPSHOT_SCATTER" && !complete) return "mixed";
    return settings.get(key)[0];
}

// A protected scan is required by merge_ranges::mode. Compare slots
// against fenced so both process the same merged results. Keep the
// handoff override present. Its presence is part of the warm identity.
function alternatives(key, complete) {
    if (key === "LARP_PSO_HOLD_REUSE" && !complete) return ["omit", "paired", "roots", "repeat", "eager"];
    if (key === "LARP_INFLATE_REUSE" && !complete) return ["omit", "entries", "spares", "scratch", "combined"];
    if (key === "LARP_DETILE_GROUP" && !complete) return ["omit", "tile"];
    const start = initial(key, complete);
    const values = settings.get(key).filter(v => v !== start);
    return key === "LARP_SNAPSHOT_SCAN" || key === handoff ? values : ["omit", ...values];
}
const sets = ["control", "combined", "scatter-control", "scatter-combined",
    "direct-control", "direct-combined", "direct-scatter-control", "direct-scatter-combined",
    "complete-control", "complete-combined"];

// Values come only from the table. No user-supplied environment string,
// shell command, installation, local path or ambient override is copied.
export function trialPlan(name) {
    if (typeof name !== "string") throw new PlanError("Provide one comparison name.");
    const [base, key, value, ...rest] = name.split("/");
    if (!sets.includes(base) || rest.length) throw new PlanError("Unknown comparison.");
    const grouped = base.endsWith("combined");
    const complete = base.startsWith("complete-");
    const useScatter = complete || base.includes("scatter-");
    const useDirect = complete || base.startsWith("direct-");
    const flags = new Map();
    if (grouped) {
        for (const flag of settings.keys()) {
            if ((flag === scatter && !useScatter) || (flag === placement && !useDirect)) continue;
            if (!complete && workers.has(flag)) continue;
            flags.set(flag, initial(flag, complete));
        }
    }
    if (key !== undefined) {
        if (!flags.has(key)) throw new PlanError("The factor is outside this comparison.");
        if (!alternatives(key, complete).includes(value)) throw new PlanError("Choose a listed alternative. Preserve the protected scan and handoff override.");
        if (value === "omit") flags.delete(key);
        else flags.set(key, value);
    }
    const timing = { LARP_NO_MODS: "1", LARP_RT: "hardware" };
    if (useScatter) timing[control] = "1";
    if (useDirect) timing[direct] = "1";
    if (complete) {
        timing.LARP_PSO_FIRST_BIND_LOCK = "1";
        timing.LARP_THIN_STEAL_SMALLEST = "1";
        timing[handoff] = "0";
        if (!grouped) timing.LARP_INFLATE_PEERS = "standard";
    }
    Object.assign(timing, Object.fromEntries(flags));
    const absent = [...settings.keys(), control, direct, bins, ...legacy].filter(k => !(k in timing));
    // Leave worker counts, cache and codec settings identical.
    const matched = key === undefined && grouped ? base.replace(/combined$/, "control") : base;
    const choices = grouped && key === undefined ? Object.fromEntries(
        [...flags.keys()].map(k => [k, alternatives(k, complete)])
    ) : {};
    return {
        name, matched, scored: false, hardwareVerified: false,
        timing: { features: ["compiler-trials"], set: timing, unset: [...absent, logs] },
        diagnostics: {
            features: ["compiler-trials", "diagnostics"],
            set: { ...timing, [logs]: "1" }, unset: absent,
        },
        factors: [...flags.keys()], choices,
    };
}

export function comparisons() {
    return sets.map(name => {
        const { matched, factors, choices } = trialPlan(name);
        return { name, matched, factors: factors.length, choices };
    });
}

// Distinguish an experiment family from the specific shader, allocator or search that ran.
// A tight linear copy is shared between quads and tiles. It cannot prove
// an indexed dispatch used either path.
const programs = new Map([
    ["LARP_RT_TRIANGLE_COPIES", { pairs: "TRI_PAIR", shared: "TRI_SHARED", quads: "TRI_QUADS", tiles: "TRI_TILES" }],
    ["LARP_RT_PACKED_READS", { blocks: "PACK_BLOCKS", words: "PACK_WORDS" }],
    ["LARP_RT_INSTANCE_SEARCH", {
        two: "RT_LOOKUP_TWO", three: "RT_LOOKUP_THREE", wide: "RT_LOOKUP_WIDE",
        pivot: "RT_LOOKUP_PIVOT", pivot_pair: "RT_LOOKUP_PIVOT_PAIR",
    }],
    ["LARP_RT_POSITION_READS", { adjacent: "POS_ADJACENT", striped: "POS_STRIPED" }],
    [placement, { index: "DS_INDEX", join: "DS_JOIN", hint: "DS_HINT", compact: "DS_COMPACT", small: "DS_SMALL" }],
    ["LARP_BARRIER_SEARCH", { texture: "BS_TEXTURE", snapshot: "BS_SNAPSHOT", combined: "BS_COMBINED" }],
    ["LARP_SNAPSHOT_SCATTER", { vector: "SS_VECTOR", pair: "SS_PAIR", quad: "SS_QUAD", balanced: "SS_BALANCED",
        trimmed: "SS_TRIMMED", mixed: "SS_MIXED", chunks: "SS_CHUNKS" }],
    [handoff, { "0": "TURN_ORIGINAL", "1": "TURN_HANDOFF", wide: "TURN_WIDE", spread: "TURN_SPREAD" }],
]);

function observations(plan, report) {
    const enabled = new Set(plan.factors);
    const activity = new Set(report.work);
    const result = {
        familyWork: plan.factors.filter(k => activity.has(k)),
        fallback: plan.factors.filter(k => report.fallback.includes(k)),
        observed: plan.factors.filter(k => report.observed.includes(k)),
        unseen: plan.factors.filter(k => report.unseen.includes(k)),
        otherWork: [...settings.keys(), bins].filter(k => !enabled.has(k) && activity.has(k)),
    };
    const active = key => {
        const value = report.counts[key];
        if (typeof value !== "string" || !/^(0|[1-9][0-9]*)$/.test(value)) {
            throw new PlanError("Missing or invalid program count.");
        }
        return value !== "0";
    };
    const selected = plan.diagnostics.set;
    result.programs = [];
    for (const [key, variants] of programs) {
        const expected = selected[key] ?? (key === handoff ? "0" : null);
        const recorded = Object.keys(variants).filter(k => active(variants[k]));
        result.programs.push({
            key, expected, recorded,
            ...(key === handoff ? { unit: "lock turns" } : {}),
            other: recorded.filter(k => k !== expected),
            seen: expected !== null && recorded.includes(expected),
        });
    }
    result.pipelineRecordWork = {
        paired: active("PH_DUAL"), fresh: active("PH_FRESH"), upgraded: active("PH_UPGRADE"),
    };
    result.loanWork = {
        transferred: active("SP_TAKE"), oversized: active("SP_LARGE"), busy: active("SP_BUSY"),
    };
    result.decodeRecoveryWork = {
        available: active("ZLIB_RESUME"), retained: active("ZLIB_PIN"), completed: active("ZLIB_RECOVERED"),
    };
    result.uploadHoldWork = {
        sources: active("UH_SOURCE"), outputs: active("UH_SCRATCH"),
        transfers: active("UH_MOVE"), widths: active("UH_QUERIES"),
    };
    result.detileWork = {
        tiled: active("TILED_UPLOADS"), skipped: active("DW_SAME"), partial: active("DW_PARTIAL"),
    };
    result.mipRecordWork = {
        compact: active("MR_DENSE") || active("MR_LISTED"), reuse: active("MR_REUSE"),
        scan: active("MR_ADVANCE"), bands: active("MR_BANDS"),
    };
    result.mipFootprintWork = {
        exact: active("FP_EXACT"), layers: active("FP_LAYER"), checked: active("FP_CHECKED"),
        uploads: active("FP_UPLOAD"), readbacks: active("FP_READ"),
    };
    result.compactLookupWork = {
        indexed: active("CR_INDEXED"), repeated: active("CR_REPEATED"), checked: active("CR_CHECKED"),
    };
    result.releaseWork = {
        checked: active("RQ_CHECKED"), staged: active("RQ_STEPS"), pressure: active("RQ_PRESSURE"),
    };
    result.textureSearchWork = {
        requested: active("TM_REQUESTS"), skipped: active("TM_SKIP"), audited: active("TM_AUDIT"),
    };
    result.budgetReadWork = {
        totals: active("TB_TOTAL_FAST"), totalsDue: active("TB_TOTAL_DUE"),
        pages: active("TB_PAGE_FAST"), pagesDue: active("TB_PAGE_DUE"),
    };
    result.textureInfoWork = {
        local: active("TX_LOCAL"), driver: active("TX_DRIVER"), clear: active("TX_CLEAR"),
        replaced: active("TX_REPLACE"), bypassed: active("TX_BYPASS"),
    };
    result.layoutWork = {
        parameters: active("LAYOUT_PARAMS"), samplers: active("LAYOUT_SAMPLERS"),
        repack: active("LAYOUT_REPACK"), probe: active("LAYOUT_PROBE"), matched: active("LAYOUT_PEER"),
    };
    result.peerWork = {
        beforeRead: active("ZLIB_READ"), beforeDecode: active("ZLIB_DECODE"), fresh: active("ZLIB_FRESH"),
        spare: active("ZLIB_SPARE"), ready: active("ZLIB_READY"), completed: active("ZLIB_DONE"),
    };
    result.heapWork = {
        bounded: active("BH_BOUND"), prefix: active("BH_PREFIX"), refill: active("BH_REFILL"),
    };
    result.transientWork = {
        local: active("RTP_LOCAL"), skipped: active("RTP_EMPTY"),
        loan: active("RTP_LOAN"), eligible: active("RTP_ELIGIBLE"),
    };
    result.queueWork = {
        order: active("QUEUE_SORT"), rank: active("QUEUE_RANK"), lookup: active("QUEUE_LOOKUP"),
        stopped: active("QUEUE_STOP"), edge: active("QUEUE_FRONT") || active("QUEUE_BACK"),
    };
    result.constantWork = {
        local: active("CBV_LOCAL"), checked: active("CBV_CHECKED"), repeat: active("CBV_REPEAT"),
        window: active("CBV_WINDOW"), group: active("CBV_INDEX"), recent: active("CBV_RECENT"),
        reused: active("CBV_REUSED"), legacy: active("CBV_LEGACY"),
    };
    result.earlyUnlock = active("TURN_RELEASE");
    result.sharedLinear = active("TRI_LINEAR");
    result.buildWork = {
        inline: active("ORDER_INLINE"), runs: active("ORDER_RUNS"), borrowed: active("TARGET_DEFERRED"),
        scratch: ["SPAN_ORDERED", "SPAN_SAME", "SPAN_NEXT", "SPAN_BACK"].some(active),
    };
    // Diagnostics retains a CPU copy. Only a timing build can use the
    // array storage reuse requested by these three instance-table modes.
    result.unavailableInDiagnostics = ["guarded", "combined", "arrays"].includes(selected.LARP_RT_INSTANCE_TABLE)
        ? ["LARP_RT_INSTANCE_TABLE arrays"] : [];
    return result;
}

export function trialCoverage(name, report) {
    const plan = trialPlan(name);
    if (report?.format !== "vodka-trials-v31" || report.phase !== "play") {
        throw new PlanError("Use a v31 gameplay diagnostic. Preparation and older logs cannot establish this comparison.");
    }
    // Accept only a report from the strict parser. Never score these runs
    // or infer that a requested setting was applied by a launcher.
    return {
        name, matched: plan.matched, samples: report.samples,
        scored: false, hardwareVerified: false, configurationVerified: false,
        textureDetail: report.textureDetail,
        cumulative: observations(plan, report.cumulative),
        afterFirstSample: report.afterFirstSample && observations(plan, report.afterFirstSample),
    };
}
