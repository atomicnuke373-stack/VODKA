// Local, offline analysis. A report has no release or scoring authority.
import { open } from "node:fs/promises";
import { CaptureError, report, reportWithBinds } from "./lib/presentmon.mjs";

function options(args) {
    if (args.length === 3 && args[0] === "--bind-windows" &&
        args.slice(1).every(x => x && !x.startsWith("--")) && args[1] !== args[2]) {
        return [args[2], undefined, args[1]];
    }
    if (args.length === 1 && !args[0].startsWith("--")) return [args[0], undefined];
    if (args.length === 3 && args[0] === "--qpc-hz" && /^[1-9]\d{0,14}$/.test(args[1])) {
        return [args[2], Number(args[1])];
    }
    throw new CaptureError("Usage: node scripts/presentmon.mjs [--qpc-hz FREQUENCY | --bind-windows TRACE] CSV");
}

async function read(file, trace = false) {
    const fd = await open(file, "r");
    try {
        const before = await fd.stat();
        if (!before.isFile() || !before.size || before.size > (trace ? 64 : 32) * 1024 * 1024) {
            throw new CaptureError(trace ? "Provide a completed regular trace no larger than 64 MiB." :
                "Provide a completed regular CSV no larger than 32 MiB.");
        }
        const data = Buffer.alloc(before.size);
        let at = 0;
        while (at < data.length) {
            const { bytesRead } = await fd.read(data, at, data.length - at, at);
            if (!bytesRead) throw new CaptureError(trace ? "Incomplete bind trace." : "Incomplete CSV.");
            at += bytesRead;
        }
        const after = await fd.stat();
        if (after.size !== before.size || after.mtimeMs !== before.mtimeMs) {
            throw new CaptureError(trace ? "Bind trace changed during analysis." :
                "CSV changed during analysis. Wait for the recording to close.");
        }
        return new TextDecoder("utf-8", { fatal: true }).decode(data);
    } finally {
        await fd.close();
    }
}

try {
    const [path, hz, trace] = options(process.argv.slice(2));
    const csv = await read(path);
    const output = trace ? reportWithBinds(csv, await read(trace, true)) : report(csv, hz);
    console.log(JSON.stringify(output, null, 2));
} catch (error) {
    console.error(error instanceof CaptureError ? error.message :
        process.argv[2] === "--bind-windows" ? "Unable to read the UTF-8 diagnostic files." : "Unable to read this UTF-8 CSV.");
    process.exitCode = 1;
}
