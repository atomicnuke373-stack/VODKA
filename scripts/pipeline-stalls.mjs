// Developer tool. Training is offline, with no executable or settings changes.
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { stat } from "node:fs/promises";
import { createInterface } from "node:readline";
import { addBind, addFirst, addListBind, addTiming, isTrainingBind, selectFirstKeys, selectListKeys, selectKeys, MAX_KEYS, MIN_US } from "./lib/pipeline-stalls.mjs";

async function readLog(file, collect = addBind) {
    const initial = await stat(file);
    if (!initial.isFile() || initial.size > 512 * 1024 * 1024) {
        throw new Error("Use a completed regular file no larger than 512 MiB.");
    }
    const totals = new Map();
    let launched = false;
    let sawBind = false;
    let finished = false;
    const hash = createHash("sha256");
    const stream = createReadStream(file, { encoding: "utf8" });
    const lines = createInterface({ input: stream, crlfDelay: Infinity });
    try {
        for await (const line of lines) {
            if (line.startsWith("[launcher] Play • ")) {
                if (launched || sawBind || totals.size) throw new Error("Provide one session per control log.");
                launched = true;
                continue;
            }
            if (line.startsWith("[launcher] Play ")) {
                if (!launched || finished || line.trim() !== "[launcher] Play finished") {
                    throw new Error("A launcher session did not finish normally.");
                }
                finished = true;
                continue;
            }
            // A filtered record still belongs to a session. Do not silently
            // join launches when a repeat or a fast API call was outside it.
            if (isTrainingBind(collect, line)) {
                if (finished) throw new Error("Unexpected bind after Play finished.");
                sawBind = true;
            }
            if (collect(totals, line)) {
                if (finished) throw new Error("Unexpected bind after Play finished.");
                hash.update(line.replace(/\x1b\[[0-9;]*m/g, "")).update("\n");
            }
        }
    } finally {
        lines.close();
        stream.destroy();
    }
    if (launched && !finished) throw new Error("Incomplete launcher session.");
    const final = await stat(file);
    if (initial.size !== final.size || initial.mtimeMs !== final.mtimeMs || initial.ino !== final.ino) {
        throw new Error("A log changed during analysis.");
    }
    return { id: hash.digest("hex"), totals };
}

async function main(args) {
    if (args[0] === "--timing") {
        if (args.length !== 2 || args[1].startsWith("-")) {
            throw new Error("Use node scripts/pipeline-stalls.mjs --timing session.log");
        }
        const { totals } = await readLog(args[1], addTiming);
        if (totals.size === 0) throw new Error("No slow binds with API timings in this log.");
        const groups = Object.fromEntries(totals);
        console.log(JSON.stringify({ thresholdUs: MIN_US, groups }, null, 2));
        return;
    }
    const first = args[0] === "--first";
    const lists = args[0] === "--lists";
    if (first || lists) args.shift();
    const json = args[0] === "--json";
    if (json) args.shift();
    let limit = 128;
    if (args[0] === "--limit") {
        args.shift();
        const raw = args.shift() ?? "";
        limit = /^[1-9]\d{0,2}$/.test(raw) ? Number(raw) : 0;
    }
    if (args.length < 2 || args.length > 16 || args.some(s => s.startsWith("-"))
        || limit < 1 || limit > MAX_KEYS) {
        throw new Error("Use node scripts/pipeline-stalls.mjs [--first|--lists] [--json] [--limit 1..512] control1.log control2.log [...]");
    }
    const runs = [];
    for (const file of args) runs.push(await readLog(file, lists ? addListBind : first ? addFirst : addBind));
    const report = lists ? selectListKeys(runs, limit) : first ? selectFirstKeys(runs, limit) : selectKeys(runs, limit);
    console.log(json ? JSON.stringify(report, null, 2) : report.value);
}

main(process.argv.slice(2)).catch(error => {
    console.error(error.code ? "Could not read a control log." : error.message);
    process.exitCode = 1;
});
