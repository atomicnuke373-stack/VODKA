// Manual, foreground Windows verification. No game, package or launcher is run.
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { checkEnvironment, plan, verify } from "./lib/experiment-checks.mjs";

function main(args) {
    if (args.length !== 1 || !["--plan", "--run"].includes(args[0])) {
        throw new Error("Use --plan for a preview or --run on an isolated Windows x64 worker");
    }
    const steps = plan();
    if (args[0] === "--plan") {
        console.log(JSON.stringify(steps, null, 2));
        return;
    }
    checkEnvironment(process.platform, process.arch, process.env);
    const cwd = fileURLToPath(new URL("../", import.meta.url));
    let rust = 0;
    let node = 0;
    let builds = 0;
    for (const step of steps) {
        const tool = step.tool === "node" ? process.execPath : "cargo.exe";
        console.log("Checking " + step.title);
        const result = spawnSync(tool, step.args, {
            cwd, encoding: "utf8", shell: false, windowsHide: true,
            stdio: ["ignore", "pipe", "pipe"], maxBuffer: 16 * 1024 * 1024,
            env: { ...process.env, CARGO_TERM_COLOR: "never" },
        });
        try {
            const count = verify(step, result);
            if (step.kind === "rust") rust += count;
            if (step.kind === "node") node += count;
            if (step.kind === "build") builds++;
            if (step.marker) console.log(step.marker);
        } catch (error) {
            // Print failures on the worker only. Do not collect any test files.
            if (result.error?.code) console.error(result.error.code);
            for (const stream of [result.stdout, result.stderr]) {
                if (stream) console.error(stream.slice(-8192));
            }
            throw error;
        }
    }
    console.log(JSON.stringify({ rust, node, builds, gameLaunched: false, hardwareVerified: false }));
}

try {
    main(process.argv.slice(2));
} catch (error) {
    console.error(error.message);
    process.exitCode = 1;
}
