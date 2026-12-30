// Read one completed local log. No writes, uploads or process launches.
import { open } from "node:fs/promises";
import { reader, TrialError } from "./lib/trial-report.mjs";
import { comparisons, trialPlan, trialCoverage, PlanError } from "./lib/trial-plan.mjs";

async function read(args) {
    if (args.length !== 1 || !args[0] || args[0].startsWith("--")) {
        throw new TrialError("Usage: node scripts/trial-report.mjs LOG");
    }
    const fd = await open(args[0], "r");
    try {
        const before = await fd.stat({ bigint: true });
        if (!before.isFile() || before.size <= 0n || before.size > 512n * 1024n * 1024n) {
            throw new TrialError("Provide a closed regular log no larger than 512 MiB.");
        }
        const parse = reader();
        const decoder = new TextDecoder("utf-8", { fatal: true });
        const data = Buffer.alloc(64 * 1024);
        const size = Number(before.size);
        for (let at = 0; at < size;) {
            const { bytesRead } = await fd.read(data, 0, Math.min(data.length, size - at), at);
            if (bytesRead === 0) throw new TrialError("Incomplete log.");
            parse.feed(decoder.decode(data.subarray(0, bytesRead), { stream: true }));
            at += bytesRead;
        }
        parse.feed(decoder.decode());
        const after = await fd.stat({ bigint: true });
        if (before.size !== after.size || before.mtimeNs !== after.mtimeNs) {
            throw new TrialError("The log changed during analysis. Close the session first.");
        }
        return parse.finish();
    } finally {
        await fd.close();
    }
}

async function main(args) {
    if (args[0] === "--plan") {
        if (args.length === 1) return comparisons();
        if (args.length === 2) return trialPlan(args[1]);
        throw new PlanError("Use --plan with at most one comparison name.");
    }
    if (args[0] === "--coverage") {
        if (args.length !== 3) throw new PlanError("Use --coverage NAME LOG.");
        const plan = trialPlan(args[1]);
        return trialCoverage(plan.name, await read([args[2]]));
    }
    return read(args);
}

try {
    console.log(JSON.stringify(await main(process.argv.slice(2)), null, 2));
} catch (error) {
    const expected = error instanceof TrialError || error instanceof PlanError;
    console.error(expected ? error.message : "Unable to read this UTF-8 log.");
    process.exitCode = 1;
}
