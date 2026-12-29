// Local, offline analysis. A report has no release or scoring authority.
import { open } from "node:fs/promises";
import { CaptureError, report } from "./lib/presentmon.mjs";

function options(args) {
    if (args.length === 1 && !args[0].startsWith("--")) return [args[0], undefined];
    if (args.length === 3 && args[0] === "--qpc-hz" && /^[1-9]\d{0,14}$/.test(args[1])) {
        return [args[2], Number(args[1])];
    }
    throw new CaptureError("Usage: node scripts/presentmon.mjs [--qpc-hz FREQUENCY] CSV");
}

async function read(file) {
    const fd = await open(file, "r");
    try {
        const before = await fd.stat();
        if (!before.isFile() || !before.size || before.size > 32 * 1024 * 1024) {
            throw new CaptureError("Provide a completed regular CSV no larger than 32 MiB.");
        }
        const data = Buffer.alloc(before.size);
        let at = 0;
        while (at < data.length) {
            const { bytesRead } = await fd.read(data, at, data.length - at, at);
            if (!bytesRead) throw new CaptureError("Incomplete CSV.");
            at += bytesRead;
        }
        const after = await fd.stat();
        if (after.size !== before.size || after.mtimeMs !== before.mtimeMs) {
            throw new CaptureError("CSV changed during analysis. Wait for the recording to close.");
        }
        return new TextDecoder("utf-8", { fatal: true }).decode(data);
    } finally {
        await fd.close();
    }
}

try {
    const [path, hz] = options(process.argv.slice(2));
    const output = report(await read(path), hz);
    console.log(JSON.stringify(output, null, 2));
} catch (error) {
    console.error(error instanceof CaptureError ? error.message : "Unable to read this UTF-8 CSV.");
    process.exitCode = 1;
}
