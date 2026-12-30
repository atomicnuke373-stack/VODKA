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
const routes = [
    ["LARP_RT_INSTANCE_SEARCH",
        ["RT_LOOKUP_TWO", "RT_LOOKUP_THREE", "RT_LOOKUP_WIDE", "RT_LOOKUP_PIVOT", "RT_LOOKUP_PIVOT_PAIR"],
        ["RT_LOOKUP_REFUSED", "RT_LOOKUP_NO_KEY", "RT_LOOKUP_SHORT"],
        ["RT_LOOKUP_ORIGINAL", "RT_LOOKUP_EMPTY", "RT_LOOKUP_ENCODED_INPUTS"]],
    ["LARP_RT_INSTANCE_TABLE", ["RT_TABLE_FIRST", "RT_TABLE_SECOND"], ["RT_TABLE_MAP"],
        ["RT_TABLE_WALKS", "RT_TABLE_PAUSED", "RT_TABLE_RESUMED"]],
    ["LARP_COPY_SLAB_BINS", ["BIN_SHORTENED"], [], ["BIN_ORDINARY", "BIN_OMITTED_BYTES"]],
    ["LARP_COPY_SLAB_RETURN", ["SLOT_DIRECT", "SLOT_MOVED"], ["SLOT_SCAN"], []],
];
const scanPaths = [["SCAN_LINEAR"], ["SCAN_SORT"], ["SCAN_INPUT", "SCAN_OUTPUT", "SCAN_REFERENCE"]];
const routedGroups = [...transferGroups.map(([key, active, fallback, observed = []]) =>
    key === "LARP_SNAPSHOT_SCAN" ? [key, [...active, ...scanPaths[0]], [...fallback, ...scanPaths[1]],
        [...observed, ...scanPaths[2]]] : [key, active, fallback, observed]), ...routes];
export const routeNames = Object.freeze([...transferNames,
    ...routes.flatMap(([, work, fallback, observed]) => [...work, ...fallback, ...observed]),
    ...scanPaths.flat(),
]);
const submissions = [
    ["LARP_RT_TRIANGLE_COPIES",
        ["TRI_PAIR", "TRI_SHARED"],
        ["TRI_REFUSED", "TRI_GENERIC"],
        ["TRI_ORIGINAL", "TRI_INPUTS", "TRI_PAIRS", "TRI_GROUPS_AVOIDED"]],
    ["LARP_SEND_AS_PREPARED_SEARCH",
        ["CUT_SKIPPED", "CUT_SENT_EXTRA"],
        ["CUT_RESTRICTED", "CUT_TAIL", "CUT_VETO"],
        ["CUT_CHECK", "CUT_REJECTED", "CUT_SELECTED", "CUT_REPORT", "CUT_SENT_BASE", "CUT_WAIT", "CUT_MISMATCH", "CUT_ORDER", "CUT_DEPENDENCY", "CUT_UNMATCHED", "CUT_VISITED"]],
];
const submissionGroups = [...routedGroups, ...submissions];
export const submissionNames = Object.freeze([...routeNames,
    ...submissions.flatMap(([, work, fallback, observed]) => [...work, ...fallback, ...observed]),
]);
// Extend two existing groups without duplicating their labels in the
// report. The comparison path never counts as a live card refresh.
const detailGroups = [
    ["LARP_RT_PACKED_READS", ["PACK_BLOCKS", "PACK_WORDS"], ["PACK_REFUSED"],
        ["PACK_ORIGINAL", "PACK_INPUTS", "PACK_EMPTY", "PACK_REUSED"]],
    ["LARP_CARD_REFRESH_SEARCH", ["REFRESH_RESUMED", "REFRESH_NARROWED"], [],
        ["REFRESH_AVOIDED", "REFRESH_ROWS", "REFRESH_CHECK", "REFRESH_MISMATCH",
            "REFRESH_TRY_RESUME", "REFRESH_TRY_NARROW", "REFRESH_TRY_AVOID", "REFRESH_TRY_ROWS"]],
    ["LARP_PIPELINE_BLOB_READ", ["BLOB_RECYCLED", "BLOB_EMPTY", "BLOB_LOCKS"], ["BLOB_BYPASS"],
        ["BLOB_REUSED_BYTES", "BLOB_FRESH", "BLOB_BUSY"]],
    ["LARP_INFLATE_REUSE", ["RECORD_MOVED"], ["RECORD_RETRY"],
        ["RECORD_STARTED", "RECORD_INIT_BYTES", "RECORD_WARM_BYTES", "RECORD_MOVED_BYTES"]],
];
const completeGroups = submissionGroups.map(([key, work, fallback, observed = []]) => {
    const extra = detailGroups.find(([name]) => name === key);
    return extra ? [key, [...work, ...extra[1]], [...fallback, ...extra[2]], [...observed, ...extra[3]]] :
        [key, work, fallback, observed];
});
for (const item of detailGroups) {
    if (!submissionGroups.some(([key]) => key === item[0])) completeGroups.push(item);
}
export const detailNames = Object.freeze([...submissionNames,
    ...detailGroups.flatMap(([, work, fallback, observed]) => [...work, ...fallback, ...observed]),
]);
// Only CPU work used by the recording belongs in work. Checked routes
// retain the reference and cannot establish activation of any shortcut.
const buildGroup = [
    "LARP_RT_BUILD_ORDER",
    ["ORDER_INLINE", "ORDER_RUNS", "TARGET_DEFERRED", "SPAN_ORDERED", "SPAN_SAME", "SPAN_NEXT", "SPAN_BACK"],
    ["SPAN_SEARCH", "SPAN_STOP", "SPAN_SMALL"],
    ["ORDER_BARRIERS", "ORDER_TREES", "ORDER_CHECK", "ORDER_MISMATCH", "TARGET_SKIPPED",
        "TARGET_SELECTED", "TARGET_OVERFLOW", "TARGET_CHECK", "TARGET_MISMATCH", "SPAN_CHECK", "SPAN_MISMATCH"],
];
const buildGroups = [...completeGroups, buildGroup];
export const buildNames = Object.freeze([...detailNames, ...buildGroup.slice(1).flat()]);
const blockPaths = ["TRI_QUADS", "TRI_TILES", "TRI_LINEAR"];
const blockTotals = ["TRI_BLOCKS", "TRI_EDGES"];
const blockGroups = buildGroups.map(([key, work, fallback, seen = []]) =>
    key === "LARP_RT_TRIANGLE_COPIES" ? [key, [...work, ...blockPaths], fallback, [...seen, ...blockTotals]] :
        [key, work, fallback, seen]);
export const blockNames = Object.freeze([...buildNames, ...blockPaths, ...blockTotals]);
const positionGroup = ["LARP_RT_POSITION_READS", ["POS_ADJACENT", "POS_STRIPED"], ["POS_REFUSED"],
    ["POS_ORIGINAL", "POS_INPUTS", "POS_REUSED", "POS_PAIRS", "POS_WIDE"]];
const positionGroups = [...blockGroups, positionGroup];
export const positionNames = Object.freeze([...blockNames, ...positionGroup.slice(1).flat()]);
const directGroup = ["LARP_DIRECT_SLAB_FIT", ["DS_INDEX", "DS_JOIN", "DS_HINT", "DS_COMPACT", "DS_SMALL"],
    ["DS_DISABLED", "DS_FAILED"], ["DS_ORIGINAL", "DS_JOINED", "DS_CACHED", "DS_NEW"]];
const directGroups = [...positionGroups, directGroup];
export const directNames = Object.freeze([...positionNames, ...directGroup.slice(1).flat()]);
const barrierGroup = ["LARP_BARRIER_SEARCH", ["BS_TEXTURE", "BS_SNAPSHOT", "BS_COMBINED"], ["BS_FALLBACK"],
    ["BS_CHECK", "BS_MISMATCH", "BS_PREFIX", "BS_TABLE", "BS_SINGLE", "BS_SOURCE"]];
const barrierGroups = [...directGroups, barrierGroup];
export const barrierNames = Object.freeze([...directNames, ...barrierGroup.slice(1).flat()]);
const scatterGroup = ["LARP_SNAPSHOT_SCATTER",
    ["SS_VECTOR", "SS_PAIR", "SS_QUAD", "SS_BALANCED", "SS_TRIMMED", "SS_MIXED"], ["SS_FALLBACK"],
    ["SS_ORIGINAL", "SS_CLEAN", "SS_RUNS", "SS_SLOTS", "SS_COPIES", "SS_BYTES"]];
const scatterGroups = [...barrierGroups, scatterGroup];
export const scatterNames = Object.freeze([...barrierNames, ...scatterGroup.slice(1).flat()]);
const workerPaths = [
    ["LARP_THIN_LARGEST_FIRST", [
        "QUEUE_SORT", "QUEUE_RANK", "QUEUE_LOOKUP", "QUEUE_STOP", "QUEUE_FRONT", "QUEUE_BACK",
    ], [], ["QUEUE_WEIGHTS"]],
    ["LARP_CBV_SCRATCH_REUSE", [
        "CBV_LOCAL", "CBV_CHECKED", "CBV_REPEAT", "CBV_WINDOW", "CBV_INDEX", "CBV_RECENT", "CBV_REUSED", "CBV_LEGACY",
    ], [], ["CBV_MISMATCH"]],
    ["LARP_PSO_BIND_HANDOFF", ["TURN_HANDOFF", "TURN_WIDE", "TURN_SPREAD"], [], ["TURN_ORIGINAL", "TURN_RELEASE"]],
];
const workerGroups = [...scatterGroups, ...workerPaths];
export const workerNames = Object.freeze([...scatterNames, ...workerPaths.flatMap(row => row.slice(1).flat())]);
const chunkTotals = ["SS_CHUNK_SLOTS", "SS_CHUNK_ENTRIES", "SS_CHUNK_GROUPS", "SS_PREVIOUS_GROUPS"];
const chunkGroups = workerGroups.map(([key, active, other, checks = []]) =>
    key === "LARP_SNAPSHOT_SCATTER" ? [key, [...active, "SS_CHUNKS"], other, [...checks, ...chunkTotals]]
        : [key, active, other, checks]);
export const chunkNames = Object.freeze([...workerNames, "SS_CHUNKS", ...chunkTotals]);
const rtActive = ["RTP_LOCAL", "RTP_EMPTY", "RTP_LOAN"];
const rtChecks = ["RTP_SHARED", "RTP_DRAIN", "RTP_FIT", "RTP_MISS", "RTP_MISS_BYTES",
    "RTP_REFUSED", "RTP_ELIGIBLE", "RTP_EXTRA_BYTES", "RTP_RESERVED", "RTP_YIELD"];
const transientGroups = [...chunkGroups, ["LARP_RT_TRANSIENT_POOL", rtActive, [], rtChecks]];
export const transientNames = Object.freeze([...chunkNames,
    "RTP_LOCAL", "RTP_SHARED", "RTP_EMPTY", "RTP_DRAIN", "RTP_FIT", "RTP_MISS", "RTP_MISS_BYTES",
    "RTP_REFUSED", "RTP_ELIGIBLE", "RTP_LOAN", "RTP_EXTRA_BYTES", "RTP_RESERVED", "RTP_YIELD",
    "DETAIL_CHOICES", "DETAIL_COARSER", "DETAIL_INVALID", "DETAIL_SAMPLES"]);
const heapActive = ["BH_BOUND", "BH_PREFIX", "BH_REFILL"];
const heapChecks = ["BH_LINEAR", "BH_VISITS", "BH_REFILL_LINEAR", "BH_MISMATCH"];
const heapGroups = [...transientGroups, ["LARP_BUFFER_HEAP_SEARCH", heapActive, [], heapChecks]];
export const heapNames = Object.freeze([...transientNames, ...heapActive, ...heapChecks]);
const peerGroups = [...heapGroups, ["LARP_INFLATE_PEERS", ["ZLIB_DONE"], ["ZLIB_BUSY"],
    ["ZLIB_WATCH", "ZLIB_READ", "ZLIB_DECODE", "ZLIB_FRESH", "ZLIB_SPARE", "ZLIB_READY", "ZLIB_BYTES", "ZLIB_FAILED"]]];
export const peerNames = Object.freeze([...heapNames, "ZLIB_WATCH", "ZLIB_READ", "ZLIB_DECODE", "ZLIB_FRESH",
    "ZLIB_SPARE", "ZLIB_BUSY", "ZLIB_READY", "ZLIB_DONE", "ZLIB_BYTES", "ZLIB_FAILED"]);
const layoutGroups = [...peerGroups, ["LARP_ROOT_LOOKUP",
    ["LAYOUT_PARAMS", "LAYOUT_SAMPLERS", "LAYOUT_PEER"], ["LAYOUT_BUSY"],
    ["LAYOUT_LOOKUP", "LAYOUT_BUFFERS", "LAYOUT_REPACK", "LAYOUT_QUIET", "LAYOUT_PROBE", "LAYOUT_CREATE"]]];
export const layoutNames = Object.freeze([...peerNames, "LAYOUT_LOOKUP", "LAYOUT_BUFFERS",
    "LAYOUT_PARAMS", "LAYOUT_SAMPLERS", "LAYOUT_REPACK", "LAYOUT_QUIET", "LAYOUT_PROBE",
    "LAYOUT_BUSY", "LAYOUT_PEER", "LAYOUT_CREATE"]);
const textureInfoGroups = [...layoutGroups, ["LARP_TEXTURE_INFO_REUSE", ["TX_LOCAL", "TX_REPLACE"], ["TX_BYPASS"],
    ["TX_QUERY", "TX_SHARED", "TX_DRIVER", "TX_INVALID", "TX_CLEAR", "TX_STORE", "TX_RACE"]]];
export const textureInfoNames = Object.freeze([...layoutNames, "TX_QUERY", "TX_LOCAL", "TX_SHARED",
    "TX_DRIVER", "TX_INVALID", "TX_CLEAR", "TX_STORE", "TX_REPLACE", "TX_RACE", "TX_BYPASS"]);
const budgetReadGroups = [...textureInfoGroups, ["LARP_TEXTURE_BUDGET_READS", ["TB_TOTAL_FAST", "TB_PAGE_FAST"], [],
    ["TB_TOTAL_FULL", "TB_TOTAL_DUE", "TB_PAGE_FULL", "TB_PAGE_DUE"]]];
export const budgetReadNames = Object.freeze([...textureInfoNames, "TB_TOTAL_FAST", "TB_TOTAL_FULL",
    "TB_TOTAL_DUE", "TB_PAGE_FAST", "TB_PAGE_FULL", "TB_PAGE_DUE"]);
const compactGroups = [...budgetReadGroups, ["LARP_COMPACT_LOOKUP", ["CR_INDEXED", "CR_REPEATED"], [],
    ["CR_LINEAR", "CR_CHECKED", "CR_PROBES", "CR_ORIGINAL", "CR_MISMATCH"]]];
export const compactNames = Object.freeze([...budgetReadNames, "CR_INDEXED", "CR_REPEATED", "CR_LINEAR",
    "CR_CHECKED", "CR_PROBES", "CR_ORIGINAL", "CR_MISMATCH"]);
const footprintGroups = [...compactGroups, ["LARP_MIP_FOOTPRINTS", ["FP_EXACT", "FP_LAYER"], [],
    ["FP_DRIVER", "FP_BYPASS", "FP_CHECKED", "FP_UPLOAD", "FP_READ", "FP_MISMATCH"]]];
export const footprintNames = Object.freeze([...compactNames, "FP_EXACT", "FP_LAYER", "FP_DRIVER",
    "FP_BYPASS", "FP_CHECKED", "FP_UPLOAD", "FP_READ", "FP_MISMATCH"]);
const recordGroups = [...footprintGroups, ["LARP_MIP_RECORDS", [
    "MR_DENSE", "MR_LISTED", "MR_REUSE", "MR_ADVANCE", "MR_BANDS",
], [], ["MR_FULL", "MR_BYTES", "MR_SKIPPED", "MR_MISMATCH"]]];
export const recordNames = Object.freeze([...footprintNames, "MR_DENSE", "MR_LISTED", "MR_REUSE",
    "MR_ADVANCE", "MR_BANDS", "MR_FULL", "MR_BYTES", "MR_SKIPPED", "MR_MISMATCH"]);
const commandGroups = recordGroups.map(def => def[0] !== "LARP_DETILE_GROUP" ? def : [
    def[0], [...def[1], "DW_SAME", "DW_PARTIAL"], def[2],
    [...(def[3] ?? []), "DW_FULL", "DW_WORDS", "DW_MISMATCH"],
]);
export const commandNames = Object.freeze([...recordNames,
    "DW_SAME", "DW_PARTIAL", "DW_FULL", "DW_WORDS", "DW_MISMATCH"]);
const holdGroups = [...commandGroups, ["LARP_UPLOAD_HOLDS", [
    "UH_SOURCE", "UH_SCRATCH", "UH_MOVE", "UH_QUERIES",
], [], ["UH_FIRST", "UH_INLINE", "UH_MISMATCH"]]];
export const holdNames = Object.freeze([...commandNames,
    "UH_SOURCE", "UH_SCRATCH", "UH_MOVE", "UH_QUERIES", "UH_FIRST", "UH_INLINE", "UH_MISMATCH"]);
const recoveryGroups = holdGroups.map(def => def[0] !== "LARP_INFLATE_PEERS" ? def : [
    def[0], [...def[1], "ZLIB_RECOVERED"], def[2],
    [...def[3], "ZLIB_DEFER", "ZLIB_RESUME", "ZLIB_FAILURE_PROBE", "ZLIB_PIN"],
]);
export const recoveryNames = Object.freeze([...holdNames,
    "ZLIB_RECOVERED", "ZLIB_DEFER", "ZLIB_RESUME", "ZLIB_FAILURE_PROBE", "ZLIB_PIN"]);
const loanGroups = recoveryGroups.map(def => def[0] !== "LARP_INFLATE_REUSE" ? def : [
    def[0], [...def[1], "SP_TAKE", "SP_LARGE"], [...def[2], "SP_BUSY"],
    [...(def[3] ?? []), "SP_POST", "SP_CHECK", "SP_BYTES"],
]);
export const loanNames = Object.freeze([...recoveryNames,
    "SP_TAKE", "SP_LARGE", "SP_BUSY", "SP_POST", "SP_CHECK", "SP_BYTES"]);
const bindingGroups = loanGroups.map(def => def[0] !== "LARP_PSO_HOLD_REUSE" ? def : [
    def[0], [...def[1], "PH_DUAL"], def[2],
    [...(def[3] ?? []), "PH_FRESH", "PH_UPGRADE", "PH_ROOT", "PH_DIRECT", "PH_MISMATCH"],
]);
export const bindingNames = Object.freeze([...loanNames,
    "PH_DUAL", "PH_FRESH", "PH_UPGRADE", "PH_ROOT", "PH_DIRECT", "PH_MISMATCH"]);
const maskGroups = bindingGroups.map(def => def[0] !== "LARP_TEXTURE_BUDGET_READS" ? def : [
    def[0], [...def[1], "TM_SKIP"], def[2],
    [...(def[3] ?? []), "TM_REQUESTS", "TM_VISITS", "TM_AUDIT", "TM_MISMATCH"],
]);
export const maskNames = Object.freeze([...bindingNames,
    "TM_REQUESTS", "TM_VISITS", "TM_SKIP", "TM_AUDIT", "TM_MISMATCH"]);
const stepGroups = maskGroups.map(def => def[0] !== "LARP_UPLOAD_HOLDS" ? def : [
    def[0], [...def[1], "RQ_STEPS"], def[2],
    [...(def[3] ?? []), "RQ_CHECKED", "RQ_BATCHES", "RQ_BYTES", "RQ_PRESSURE", "RQ_MISMATCH"],
]);
export const stepNames = Object.freeze([...maskNames,
    "RQ_CHECKED", "RQ_BATCHES", "RQ_STEPS", "RQ_BYTES", "RQ_PRESSURE", "RQ_MISMATCH"]);
const buildFailures = ["ORDER_MISMATCH", "TARGET_MISMATCH", "SPAN_MISMATCH"];

const invalidSubmissions = ["CUT_MISMATCH", "CUT_ORDER", "CUT_DEPENDENCY", "CUT_UNMATCHED"];
const mismatches = ["SNAP_MISMATCH", "RETURN_MISMATCH", "SCAN_MISMATCH"];
// An error can arrive after the last complete sample. Fail closed on
// a reported comparison failure even if that counter never reached disk.
const invalidOutput = [
    "missing snapshot comparison result", "CPU snapshot gap mismatch", "snapshot comparison order mismatch", "snapshot wait range mismatch",
    "snapshot return group mismatch", "snapshot return span mismatch",
    "snapshot merge budget mismatch", "snapshot merge prefix mismatch",
    "snapshot merge output mismatch", "snapshot merge store mismatch",
];
// One entry controls validation, ordering and reporting. A new format
// cannot silently fall back to a different table when computing deltas.
function schema(revision, fields, definitions) {
    return ["v" + revision, { revision, fields, definitions, valid: new Set(fields) }];
}
const versions = new Map([
    schema(1, names, groups),
    schema(2, allNames, expanded),
    schema(3, recordingNames, currentGroups),
    schema(4, transferNames, transferGroups),
    schema(5, routeNames, routedGroups),
    schema(6, submissionNames, submissionGroups),
    schema(7, detailNames, completeGroups),
    schema(8, buildNames, buildGroups),
    schema(9, blockNames, blockGroups),
    schema(10, positionNames, positionGroups),
    schema(11, directNames, directGroups),
    schema(12, barrierNames, barrierGroups),
    schema(13, scatterNames, scatterGroups),
    schema(14, workerNames, workerGroups),
    schema(15, chunkNames, chunkGroups),
    schema(16, transientNames, transientGroups),
    schema(17, heapNames, heapGroups),
    schema(18, peerNames, peerGroups),
    schema(19, layoutNames, layoutGroups),
    schema(20, textureInfoNames, textureInfoGroups),
    schema(21, budgetReadNames, budgetReadGroups),
    schema(22, compactNames, compactGroups),
    schema(23, footprintNames, footprintGroups),
    schema(24, recordNames, recordGroups),
    schema(25, commandNames, commandGroups),
    schema(26, holdNames, holdGroups),
    schema(27, recoveryNames, recoveryGroups),
    schema(28, loanNames, loanGroups),
    schema(29, bindingNames, bindingGroups),
    schema(30, maskNames, maskGroups),
    schema(31, stepNames, stepGroups),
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

function describe(values, { revision, fields, definitions }) {
    const work = [];
    const fallback = [];
    const unseen = [];
    const observed = [];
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
    if (revision === 1) return totals;
    const report = { ...totals, observed, split: splitCalls(values) };
    if (revision >= 3) report.recording = recording(values);
    if (revision >= 4) {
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
    if (revision >= 5) {
        // One recorded command can include null descriptors. Keep the input
        // count separate from route counts, without estimating shader reads.
        report.routes = {
            instances: {
                two: counts.RT_LOOKUP_TWO, three: counts.RT_LOOKUP_THREE, wide: counts.RT_LOOKUP_WIDE,
                pivot: counts.RT_LOOKUP_PIVOT, pivotPair: counts.RT_LOOKUP_PIVOT_PAIR,
                refused: counts.RT_LOOKUP_REFUSED, noKey: counts.RT_LOOKUP_NO_KEY,
                short: counts.RT_LOOKUP_SHORT, original: counts.RT_LOOKUP_ORIGINAL,
                empty: counts.RT_LOOKUP_EMPTY, encodedInputs: counts.RT_LOOKUP_ENCODED_INPUTS,
            },
            tables: {
                walks: counts.RT_TABLE_WALKS, first: counts.RT_TABLE_FIRST, second: counts.RT_TABLE_SECOND,
                map: counts.RT_TABLE_MAP, paused: counts.RT_TABLE_PAUSED, resumed: counts.RT_TABLE_RESUMED,
            },
            buffers: {
                shortened: counts.BIN_SHORTENED, ordinary: counts.BIN_ORDINARY, omittedBytes: counts.BIN_OMITTED_BYTES,
                direct: counts.SLOT_DIRECT, moved: counts.SLOT_MOVED, scanned: counts.SLOT_SCAN,
            },
            scan: {
                linear: counts.SCAN_LINEAR, sorted: counts.SCAN_SORT, input: counts.SCAN_INPUT,
                output: counts.SCAN_OUTPUT, reference: counts.SCAN_REFERENCE,
            },
        };
    }
    if (revision >= 6) {
        report.submissions = {
            triangles: {
                pairs: counts.TRI_PAIR, shared: counts.TRI_SHARED,
                refused: counts.TRI_REFUSED, generic: counts.TRI_GENERIC, original: counts.TRI_ORIGINAL,
                inputs: counts.TRI_INPUTS, packedPairs: counts.TRI_PAIRS, groupsAvoided: counts.TRI_GROUPS_AVOIDED,
            },
            boundaries: {
                skipped: counts.CUT_SKIPPED, extraSent: counts.CUT_SENT_EXTRA, restricted: counts.CUT_RESTRICTED,
                shortTail: counts.CUT_TAIL, veto: counts.CUT_VETO, checked: counts.CUT_CHECK,
                rejected: counts.CUT_REJECTED, extraPlanned: counts.CUT_SELECTED, report: counts.CUT_REPORT,
                ordinarySent: counts.CUT_SENT_BASE, waits: counts.CUT_WAIT, mismatch: counts.CUT_MISMATCH,
                order: counts.CUT_ORDER, dependency: counts.CUT_DEPENDENCY, unmatched: counts.CUT_UNMATCHED,
                visited: counts.CUT_VISITED,
            },
        };
    }
    if (revision >= 7) {
        report.details = {
            packed: {
                blocks: counts.PACK_BLOCKS, words: counts.PACK_WORDS, refused: counts.PACK_REFUSED,
                original: counts.PACK_ORIGINAL, inputs: counts.PACK_INPUTS,
                empty: counts.PACK_EMPTY, reused: counts.PACK_REUSED,
            },
            refresh: {
                resumed: counts.REFRESH_RESUMED, narrowed: counts.REFRESH_NARROWED,
                avoided: counts.REFRESH_AVOIDED, selected: counts.REFRESH_ROWS,
                checked: counts.REFRESH_CHECK, mismatch: counts.REFRESH_MISMATCH,
                proposedResume: counts.REFRESH_TRY_RESUME, proposedNarrow: counts.REFRESH_TRY_NARROW,
                proposedAvoided: counts.REFRESH_TRY_AVOID, proposedRows: counts.REFRESH_TRY_ROWS,
            },
            files: {
                recycled: counts.BLOB_RECYCLED, empty: counts.BLOB_EMPTY, locks: counts.BLOB_LOCKS,
                bypassed: counts.BLOB_BYPASS, reusedBytes: counts.BLOB_REUSED_BYTES,
                fresh: counts.BLOB_FRESH, busy: counts.BLOB_BUSY,
            },
            records: {
                moved: counts.RECORD_MOVED, retry: counts.RECORD_RETRY, started: counts.RECORD_STARTED,
                initializedBytes: counts.RECORD_INIT_BYTES, warmBytes: counts.RECORD_WARM_BYTES,
                movedBytes: counts.RECORD_MOVED_BYTES,
            },
        };
    }
    if (revision >= 8) {
        report.buildOrder = {
            waits: {
                inline: counts.ORDER_INLINE,
                runs: counts.ORDER_RUNS,
                barriers: counts.ORDER_BARRIERS,
                treeRows: counts.ORDER_TREES,
                checked: counts.ORDER_CHECK,
                mismatch: counts.ORDER_MISMATCH,
            },
            targets: {
                deferred: counts.TARGET_DEFERRED,
                skipped: counts.TARGET_SKIPPED,
                selected: counts.TARGET_SELECTED,
                overflow: counts.TARGET_OVERFLOW,
                checked: counts.TARGET_CHECK,
                mismatch: counts.TARGET_MISMATCH,
            },
            ranges: {
                ordered: counts.SPAN_ORDERED,
                repeated: counts.SPAN_SAME,
                forward: counts.SPAN_NEXT,
                backward: counts.SPAN_BACK,
                searched: counts.SPAN_SEARCH,
                afterMisses: counts.SPAN_STOP,
                short: counts.SPAN_SMALL,
                checked: counts.SPAN_CHECK,
                mismatch: counts.SPAN_MISMATCH,
            },
        };
    }
    if (revision >= 9) {
        report.triangleBlocks = {
            quads: counts.TRI_QUADS, tiles: counts.TRI_TILES, linear: counts.TRI_LINEAR,
            blocks: counts.TRI_BLOCKS, edges: counts.TRI_EDGES,
        };
    }
    if (revision >= 10) {
        report.positionReads = {
            adjacent: counts.POS_ADJACENT, striped: counts.POS_STRIPED, refused: counts.POS_REFUSED,
            original: counts.POS_ORIGINAL, inputs: counts.POS_INPUTS, reused: counts.POS_REUSED,
            pairs: counts.POS_PAIRS, wide: counts.POS_WIDE,
        };
    }
    if (revision >= 11) {
        report.directSlabs = {
            index: counts.DS_INDEX, join: counts.DS_JOIN, hint: counts.DS_HINT, compact: counts.DS_COMPACT,
            small: counts.DS_SMALL, disabled: counts.DS_DISABLED, failed: counts.DS_FAILED,
            original: counts.DS_ORIGINAL, joined: counts.DS_JOINED, cached: counts.DS_CACHED, new: counts.DS_NEW,
        };
    }
    if (revision >= 12) {
        report.barrierSearch = {
            texture: counts.BS_TEXTURE, snapshot: counts.BS_SNAPSHOT, combined: counts.BS_COMBINED,
            fallback: counts.BS_FALLBACK, checked: counts.BS_CHECK, mismatch: counts.BS_MISMATCH,
            prefix: counts.BS_PREFIX, table: counts.BS_TABLE, single: counts.BS_SINGLE, source: counts.BS_SOURCE,
        };
    }
    if (revision >= 13) {
        report.snapshotScatter = {
            vector: counts.SS_VECTOR, pair: counts.SS_PAIR, quad: counts.SS_QUAD, balanced: counts.SS_BALANCED,
            trimmed: counts.SS_TRIMMED, mixed: counts.SS_MIXED, fallback: counts.SS_FALLBACK,
            original: counts.SS_ORIGINAL, clean: counts.SS_CLEAN, runs: counts.SS_RUNS,
            slots: counts.SS_SLOTS, copies: counts.SS_COPIES, bytes: counts.SS_BYTES,
        };
    }
    if (revision >= 14) {
        report.queue = {
            sort: counts.QUEUE_SORT, rank: counts.QUEUE_RANK, lookup: counts.QUEUE_LOOKUP,
            stop: counts.QUEUE_STOP, front: counts.QUEUE_FRONT, back: counts.QUEUE_BACK, weights: counts.QUEUE_WEIGHTS,
        };
        report.constants = {
            local: counts.CBV_LOCAL, checked: counts.CBV_CHECKED, repeat: counts.CBV_REPEAT,
            window: counts.CBV_WINDOW, index: counts.CBV_INDEX, recent: counts.CBV_RECENT,
            reused: counts.CBV_REUSED, legacy: counts.CBV_LEGACY, mismatch: counts.CBV_MISMATCH,
        };
        report.lockTurns = {
            handoff: counts.TURN_HANDOFF, wide: counts.TURN_WIDE, spread: counts.TURN_SPREAD,
            original: counts.TURN_ORIGINAL, release: counts.TURN_RELEASE,
        };
    }
    if (revision >= 15) {
        // Logical bytes only. Each cumulative field is read independently.
        report.chunkTables = {
            batches: counts.SS_CHUNKS, slots: counts.SS_CHUNK_SLOTS, entries: counts.SS_CHUNK_ENTRIES,
            groups: counts.SS_CHUNK_GROUPS, previousGroups: counts.SS_PREVIOUS_GROUPS,
            tableBytes: String(values.SS_CHUNK_ENTRIES * 8n), previousTableBytes: String(values.SS_CHUNK_SLOTS * 16n),
        };
    }
    if (revision >= 16) {
        report.transients = {
            local: counts.RTP_LOCAL, shared: counts.RTP_SHARED, skipped: counts.RTP_EMPTY, drains: counts.RTP_DRAIN,
            fits: counts.RTP_FIT, misses: counts.RTP_MISS, missBytes: counts.RTP_MISS_BYTES,
            refused: counts.RTP_REFUSED, eligible: counts.RTP_ELIGIBLE, loans: counts.RTP_LOAN,
            extraBytes: counts.RTP_EXTRA_BYTES, reserved: counts.RTP_RESERVED, yielded: counts.RTP_YIELD,
        };
    }
    if (revision >= 17) {
        report.bufferHeaps = {
            bounded: counts.BH_BOUND, seeks: counts.BH_PREFIX, visits: counts.BH_VISITS, linear: counts.BH_LINEAR,
            refills: counts.BH_REFILL, refillLinear: counts.BH_REFILL_LINEAR, mismatch: counts.BH_MISMATCH,
        };
    }
    if (revision >= 18) {
        report.peers = {
            watched: counts.ZLIB_WATCH, beforeRead: counts.ZLIB_READ, beforeDecode: counts.ZLIB_DECODE,
            fresh: counts.ZLIB_FRESH, spare: counts.ZLIB_SPARE, busy: counts.ZLIB_BUSY,
            ready: counts.ZLIB_READY, completed: counts.ZLIB_DONE, prefixBytes: counts.ZLIB_BYTES,
            failed: counts.ZLIB_FAILED,
        };
    }
    if (revision >= 19) {
        report.layouts = {
            queries: counts.LAYOUT_LOOKUP, nonempty: counts.LAYOUT_BUFFERS,
            parameters: counts.LAYOUT_PARAMS, samplers: counts.LAYOUT_SAMPLERS,
            repacked: counts.LAYOUT_REPACK, quiet: counts.LAYOUT_QUIET,
            probes: counts.LAYOUT_PROBE, busy: counts.LAYOUT_BUSY,
            matched: counts.LAYOUT_PEER, creates: counts.LAYOUT_CREATE,
        };
    }
    if (revision >= 20) {
        report.textureInfo = {
            queries: counts.TX_QUERY, local: counts.TX_LOCAL, shared: counts.TX_SHARED,
            driver: counts.TX_DRIVER, invalid: counts.TX_INVALID, clears: counts.TX_CLEAR,
            inserted: counts.TX_STORE, replaced: counts.TX_REPLACE, raced: counts.TX_RACE,
            bypassed: counts.TX_BYPASS,
        };
    }
    if (revision >= 21) {
        report.budgetReads = {
            totalsFast: counts.TB_TOTAL_FAST, totalsFull: counts.TB_TOTAL_FULL, totalsDue: counts.TB_TOTAL_DUE,
            pagesFast: counts.TB_PAGE_FAST, pagesFull: counts.TB_PAGE_FULL, pagesDue: counts.TB_PAGE_DUE,
        };
    }
    if (revision >= 22) {
        report.compactLookup = {
            indexed: counts.CR_INDEXED, repeated: counts.CR_REPEATED, linear: counts.CR_LINEAR,
            checked: counts.CR_CHECKED, probes: counts.CR_PROBES, original: counts.CR_ORIGINAL,
            mismatch: counts.CR_MISMATCH,
        };
    }
    if (revision >= 23) {
        report.mipFootprints = {
            exact: counts.FP_EXACT, layers: counts.FP_LAYER, misses: counts.FP_DRIVER, bypass: counts.FP_BYPASS,
            checked: counts.FP_CHECKED, uploads: counts.FP_UPLOAD, readbacks: counts.FP_READ,
            mismatch: counts.FP_MISMATCH,
        };
    }
    if (revision >= 24) {
        report.mipRecords = {
            dense: counts.MR_DENSE, listed: counts.MR_LISTED, reused: counts.MR_REUSE,
            advanced: counts.MR_ADVANCE, bands: counts.MR_BANDS, full: counts.MR_FULL,
            savedBytes: counts.MR_BYTES, skipped: counts.MR_SKIPPED, mismatch: counts.MR_MISMATCH,
        };
    }
    if (revision >= 25) {
        report.detileWrites = {
            skipped: counts.DW_SAME, partial: counts.DW_PARTIAL, full: counts.DW_FULL,
            savedWords: counts.DW_WORDS, mismatch: counts.DW_MISMATCH,
        };
    }
    if (revision >= 26) {
        report.uploadHolds = {
            skippedSources: counts.UH_SOURCE, skippedOutputs: counts.UH_SCRATCH,
            transfers: counts.UH_MOVE, avoidedQueries: counts.UH_QUERIES,
            first: counts.UH_FIRST, inline: counts.UH_INLINE, mismatch: counts.UH_MISMATCH,
        };
    }
    if (revision >= 27) {
        report.decodeRecovery = {
            completed: counts.ZLIB_RECOVERED, delayed: counts.ZLIB_DEFER, available: counts.ZLIB_RESUME,
            allocationFailures: counts.ZLIB_FAILURE_PROBE, retained: counts.ZLIB_PIN,
        };
    }
    if (revision >= 28) {
        report.spareTransfers = {
            taken: counts.SP_TAKE, oversized: counts.SP_LARGE, busy: counts.SP_BUSY,
            posts: counts.SP_POST, checked: counts.SP_CHECK, bytes: counts.SP_BYTES,
        };
    }
    if (revision >= 29) {
        report.pipelineRecords = {
            paired: counts.PH_DUAL, fresh: counts.PH_FRESH, upgraded: counts.PH_UPGRADE,
            roots: counts.PH_ROOT, direct: counts.PH_DIRECT, mismatch: counts.PH_MISMATCH,
        };
    }
    if (revision >= 30) {
        report.textureSearch = {
            requests: counts.TM_REQUESTS, visits: counts.TM_VISITS, skipped: counts.TM_SKIP,
            audited: counts.TM_AUDIT, mismatch: counts.TM_MISMATCH,
        };
    }
    if (revision >= 31) {
        report.releaseSteps = {
            checked: counts.RQ_CHECKED, batches: counts.RQ_BATCHES, steps: counts.RQ_STEPS,
            bytes: counts.RQ_BYTES, pressure: counts.RQ_PRESSURE, mismatch: counts.RQ_MISMATCH,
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
        if (raw.includes("promoted constant upload window mismatch")) fail("Constant upload comparison failed.");
        if (raw.includes("dstorage store: a stored result differs from its decode") ||
            (raw.includes("dstorage store (") && raw.includes("BCPack and plain zlib requests served ") &&
                !/\bchecked \d+, different 0\s*$/.test(raw))) {
            fail("Stored data comparison failed.");
        }
        if (raw.includes("DXR build order mismatch") || raw.includes("DXR destination order mismatch") ||
            raw.includes("DXR scratch range mismatch")) {
            fail("Ray-tracing build comparison failed.");
        }
        if (raw.includes("card refresh search mismatch")) fail("Submission check failed.");
        if (raw.includes("refresh summaries since startup") || raw.includes("card refresh searches since startup")) {
            const counts = raw.split(/\s+/).filter(s => s.startsWith("mismatch="));
            if (counts.length !== 1 || counts[0] !== "mismatch=0") fail("Submission check failed.");
        }
        if (raw.includes("submission boundary mismatch") || raw.includes("refresh summary mismatch") ||
            (raw.includes("send as prepared (LARP_SEND_AS_PREPARED=") &&
                /\b(?:order_violations|sent_with_unsent_dependency|unmatched)(?:: |=[1-9])/.test(raw))) {
            fail("Submission check failed.");
        }
        const at = raw.indexOf(tag);
        if (at === -1 && (!raw.includes(target) || summary(raw, phase, samples, version, seen))) return;
        const prefix = raw.slice(0, at);
        if (at < 0 || !origin(prefix)) {
            fail("Unexpected trial record source.");
        }
        const parts = raw.slice(at).split(" ");
        const valid = versions.get(parts[2])?.valid;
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
        if (valid.has("ZLIB_FAILED") && current.ZLIB_FAILED !== 0n) {
            fail("Late peer destination write failed.");
        }
        if (valid.has("RQ_MISMATCH") && current.RQ_MISMATCH !== 0n) {
            fail("Release accounting comparison failed.");
        }
        if (valid.has("TM_MISMATCH") && current.TM_MISMATCH !== 0n) {
            fail("Texture search comparison failed.");
        }
        if (valid.has("PH_MISMATCH") && current.PH_MISMATCH !== 0n) {
            fail("Pipeline ownership comparison failed.");
        }
        if (valid.has("UH_MISMATCH") && current.UH_MISMATCH !== 0n) {
            fail("Upload owner selection failed.");
        }
        if (valid.has("DW_MISMATCH") && current.DW_MISMATCH !== 0n) {
            fail("Detile constant replay failed.");
        }
        if (valid.has("MR_MISMATCH") && current.MR_MISMATCH !== 0n) {
            fail("Mip readback record comparison failed.");
        }
        if (valid.has("FP_MISMATCH") && current.FP_MISMATCH !== 0n) {
            fail("Mip footprint comparison failed.");
        }
        if (valid.has("CR_MISMATCH") && current.CR_MISMATCH !== 0n) {
            fail("Compaction rank comparison failed.");
        }
        if (valid.has("BH_MISMATCH") && current.BH_MISMATCH !== 0n) {
            fail("Buffer heap comparison failed.");
        }
        if (valid.has("CBV_MISMATCH") && current.CBV_MISMATCH !== 0n) {
            fail("Constant upload comparison failed.");
        }
        if (valid.has("BS_MISMATCH") && current.BS_MISMATCH !== 0n) {
            fail("Barrier search comparison failed.");
        }
        if (buildFailures.some(key => valid.has(key) && current[key] !== 0n)) {
            fail("Ray-tracing build comparison failed.");
        }
        if (mismatches.some(key => valid.has(key) && current[key] !== 0n)) {
            fail("Snapshot comparison failed.");
        }
        if (invalidSubmissions.some(key => valid.has(key) && current[key] !== 0n) ||
            (valid.has("REFRESH_MISMATCH") && current.REFRESH_MISMATCH !== 0n)) {
            fail("Submission check failed.");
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
            const format = versions.get(version);
            const delta = samples < 2 ? null :
                describe(Object.fromEntries(format.fields.map(name => [name, last[name] - first[name]])), format);
            return {
                format: "vodka-trials-" + version, phase, samples,
                scored: false, hardwareVerified: false,
                cumulative: describe(last, format), afterFirstSample: delta,
                ...(format.revision >= 16 && phase === "play" ? {
                    textureDetail: {
                        status: last.DETAIL_COARSER ? "coarser" : last.DETAIL_INVALID ? "ineligible" :
                            first.DETAIL_SAMPLES !== 1n || last.DETAIL_SAMPLES !== BigInt(samples) ||
                            last.DETAIL_CHOICES === first.DETAIL_CHOICES ? "coverage" : "no-reduction-observed",
                        choicesBetweenSamples: String(last.DETAIL_CHOICES - first.DETAIL_CHOICES),
                        finalGuardVerified: false,
                    },
                } : {}),
            };
        },
    };
}
