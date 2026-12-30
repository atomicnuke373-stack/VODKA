import assert from "node:assert/strict";
import { test } from "node:test";
import { checkEnvironment, plan, verify } from "../lib/experiment-checks.mjs";

function complete(step) {
    const names = step.expected;
    return {
        status: 0,
        stdout: [
            "running " + names.length + " tests",
            ...names.map(name => "test " + name + " ... ok"),
            "test result: ok. " + names.length +
                " passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.02s",
        ].join("\r\n"),
        stderr: "Running library tests\r\n" + step.marker + "\r\n",
    };
}

test("all selectors are literal, bounded, isolated and checked", () => {
    const suites = plan().filter(step => step.kind === "rust");
    assert.deepEqual(suites.map(s => s.expected.length), [47, 41, 60, 41, 94, 5, 9, 16, 19, 22, 29, 29, 14, 24, 24, 1, 1, 1, 1, 1, 1, 1, 1, 1, 4, 4, 7, 7, 7, 7, 14, 34, 34, 10, 18, 18, 11, 30, 30, 5, 20, 20, 1, 1, 10, 18, 18, 5, 5, 4, 4, 5, 17, 17, 1, 1, 6, 15, 15, 1, 1, 6, 11, 11, 5, 12, 12, 9, 22, 22, 7, 15, 16, 1, 1, 4, 9, 9, 9, 15, 15, 1, 1, 15, 15, 1, 12, 28, 29, 28, 28, 13, 14, 12, 12, 8, 15, 15, 4, 11, 11, 3, 3, 1, 1, 1, 6, 6, 11, 21, 28, 28, 15, 15, 21, 21, 1, 1, 3, 14, 14, 5, 11, 11, 25, 25, 25, 2, 11, 11, 1, 1, 1, 8, 8, 1, 1, 5, 5, 1, 1, 13, 20, 20, 5, 11, 20, 21, 1, 1, 18, 27, 27, 13, 13, 1, 9, 17, 17, 1, 1, 5, 11, 1, 1, 2, 4, 4, 1, 1, 8, 16, 16, 1, 1, 4, 4, 1, 1]);
    for (const step of suites) {
        const { args, expected, marker } = step;
        const app = expected.every(n => n.startsWith("evidence::tests::"));
        assert.equal(args[args.indexOf("-p") + 1] === "larp", app);
        const integration = args.includes("--test");
        assert.equal(args.includes("--lib"), !app && !integration);
        if (integration) assert.equal(args[args.indexOf("--test") + 1], "v072_cache_compat");
        assert.equal(args.includes("--bin"), app);
        if (app) assert.equal(args[args.indexOf("--bin") + 1], "vodka");
        assert.ok(args.includes("--locked") && args.includes("--exact"));
        assert.ok(args.includes("--test-threads=1"));
        assert.equal(args.includes("--ignored"), Boolean(marker));
        assert.equal(args.includes("--no-capture"), Boolean(marker));
        assert.ok(args.join(" ").length < 8000);
        assert.deepEqual(args.slice(-expected.length), expected);
        assert.equal(verify(step, complete(step)), expected.length);
    }
    const onlyTrial = name => /(?:decode_dispatch|indirect_arguments_never|residency::tracking|input_writes|::retained::|pipeline_holds|constant_scan)/.test(name);
    assert.deepEqual(suites[1].expected, suites[3].expected);
    assert.equal(suites[1].expected.filter(n => n.includes("::scratch::tests::")).length, 12);
    assert.ok(suites[3].args.includes("continuation"));
    assert.equal(suites[2].expected.some(onlyTrial), false);
    assert.equal(suites[4].expected.filter(onlyTrial).length, 31);
    assert.equal(suites[2].expected.every(n => suites[4].expected.includes(n)), true);
    assert.equal(suites[0].expected.every(n => suites[2].expected.includes(n)), true);
    assert.ok(suites[5].args.includes("compiler-trials,diagnostics"));
    assert.ok(suites[5].expected.every(n => n.startsWith("trial_counts::tests::")));
    assert.ok(suites[6].args.includes("continuation"));
    assert.ok(suites[6].expected.every(n => n.startsWith("rt::prebuild::tests::")));
    assert.ok(suites[7].args.includes("compiler-trials"));
    assert.ok(suites[8].args.includes("compiler-trials,diagnostics"));
    assert.ok(suites[6].expected.every(n => suites[7].expected.includes(n)));
    assert.ok(suites[7].expected.every(n => suites[8].expected.includes(n)));
    assert.equal(suites[8].expected.filter(n => n.includes("::sampled_")).length, 2);
    assert.ok(suites[9].args.includes("continuation"));
    assert.ok(suites[9].expected.every(n => !n.includes("::single::") && suites[10].expected.includes(n)));
    assert.deepEqual(suites[10].expected, suites[11].expected);
    assert.ok(suites[12].args.includes("continuation"));
    assert.ok(suites[12].expected.every(n => !n.includes("::first_stripes::") && suites[13].expected.includes(n)));
    assert.deepEqual(suites[13].expected, suites[14].expected);
    assert.equal(suites[13].expected.filter(n => n.includes("::prebind::first_tests::")).length, 5);
    assert.deepEqual(suites[15].expected, suites[16].expected);
    assert.ok(suites[15].marker && suites[15].marker === suites[16].marker);
    assert.ok(suites[10].expected.filter(n => n.includes("::packed::")).length === 4);
    assert.deepEqual(suites[17].expected, suites[18].expected);
    assert.ok(suites[17].marker && suites[17].marker === suites[18].marker);
    assert.deepEqual(suites[24].expected, suites[25].expected);
    assert.ok(suites[24].expected.every(n => n.startsWith("host::decoder_space::tests::")));
    assert.deepEqual(suites[26].expected, suites[27].expected);
    assert.ok(suites[26].expected.filter(n => n.includes("::retained::")).length === 6);
    assert.ok(suites[26].expected.some(n => n.includes("::decode_pack::")));
    assert.deepEqual(suites[28].expected, suites[29].expected);
    assert.ok(suites[28].expected.filter(n => n.includes("::record_storage::")).length === 4);
    assert.ok(suites[28].expected.some(n => n.includes("::decode_dispatch::")));
    assert.ok(suites[30].args.includes("continuation"));
    assert.ok(suites[30].expected.every(n => !n.includes("::cbv_reuse::") && suites[31].expected.includes(n)));
    assert.deepEqual(suites[31].expected, suites[32].expected);
    assert.ok(suites[31].expected.filter(n => n.includes("::cbv_reuse::")).length === 20);
    assert.ok(suites[33].args.includes("continuation"));
    assert.ok(suites[33].expected.every(n => !n.includes("::admission::") && suites[34].expected.includes(n)));
    assert.deepEqual(suites[34].expected, suites[35].expected);
    assert.equal(suites[34].expected.filter(n => n.includes("::admission::")).length, 8);
    assert.ok(suites[36].args.includes("continuation"));
    assert.ok(suites[36].expected.every(n => !n.includes("::binning::") && suites[37].expected.includes(n)));
    assert.deepEqual(suites[37].expected, suites[38].expected);
    assert.equal(suites[37].expected.filter(n => n.includes("::binning::")).length, 19);
    assert.ok(suites[39].args.includes("continuation"));
    assert.ok(suites[39].expected.every(n => !n.includes("::packed::") && suites[40].expected.includes(n)));
    assert.deepEqual(suites[40].expected, suites[41].expected);
    assert.equal(suites[40].expected.filter(n => n.includes("::packed::")).length, 7);
    assert.deepEqual(suites[42].expected, suites[43].expected);
    assert.ok(suites[42].marker && suites[42].marker === suites[43].marker);
    assert.ok(suites[44].args.includes("continuation"));
    assert.ok(suites[44].expected.every(n => !n.includes("::local::") && suites[45].expected.includes(n)));
    assert.deepEqual(suites[45].expected, suites[46].expected);
    assert.equal(suites[45].expected.filter(n => n.includes("::thin::local::")).length, 8);
    assert.deepEqual(suites[47].expected, suites[48].expected);
    assert.equal(suites[47].expected.filter(n => n.startsWith("cardmem::detail::tests::")).length, 4);
    assert.deepEqual(suites[49].expected, suites[50].expected);
    assert.ok(suites[49].expected.every(n => n.startsWith("evidence::tests::")));
    assert.ok(suites[51].args.includes("continuation"));
    assert.ok(suites[51].expected.every(n => !n.includes("::instance_search::") && suites[52].expected.includes(n)));
    assert.deepEqual(suites[52].expected, suites[53].expected);
    assert.equal(suites[52].expected.filter(n => n.includes("::instance_search::")).length, 9);
    assert.deepEqual(suites[54].expected, suites[55].expected);
    assert.ok(suites[54].marker && suites[54].marker === suites[55].marker);
    assert.ok(suites[56].args.includes("continuation"));
    assert.ok(suites[56].expected.every(n => !n.includes("::live_work::") && suites[57].expected.includes(n)));
    assert.deepEqual(suites[57].expected, suites[58].expected);
    assert.equal(suites[57].expected.filter(n => n.includes("::live_work::")).length, 8);
    assert.deepEqual(suites[59].expected, suites[60].expected);
    assert.ok(suites[59].marker && suites[59].marker === suites[60].marker);
    assert.ok(suites[61].args.includes("continuation"));
    assert.ok(suites[61].expected.every(n => !n.includes("::snapshot_ranges::") && suites[62].expected.includes(n)));
    assert.deepEqual(suites[62].expected, suites[63].expected);
    assert.equal(suites[62].expected.filter(n => n.includes("::snapshot_ranges::")).length, 5);
    assert.ok(suites[64].args.includes("continuation"));
    assert.ok(suites[64].expected.every(n => !n.includes("::return_ranges::") && suites[65].expected.includes(n)));
    assert.deepEqual(suites[65].expected, suites[66].expected);
    assert.equal(suites[65].expected.filter(n => n.includes("::return_ranges::")).length, 7);
    assert.ok(suites[67].args.includes("continuation"));
    assert.ok(suites[67].expected.every(n => !n.includes("::scan_results::") && suites[68].expected.includes(n)));
    assert.deepEqual(suites[68].expected, suites[69].expected);
    assert.equal(suites[68].expected.filter(n => n.includes("::scan_results::")).length, 8);
    assert.ok(suites[70].args.includes("continuation"));
    assert.ok(suites[70].expected.every(n => !n.includes("::heap_groups::") && suites[71].expected.includes(n)));
    assert.deepEqual(suites[72].expected, [
        ...suites[71].expected,
        "host::heap_groups::tests::counters_distinguish_tables_packed_constants_and_one_width",
    ]);
    assert.equal(suites[71].expected.filter(n => n.includes("::heap_groups::")).length, 8);
    assert.ok(suites[73].marker && suites[73].marker === suites[74].marker);
    assert.ok(suites[75].args.includes("continuation"));
    assert.ok(suites[75].expected.every(n => !n.includes("::merge_ranges::") && suites[76].expected.includes(n)));
    assert.deepEqual(suites[76].expected, suites[77].expected);
    assert.equal(suites[76].expected.filter(n => n.includes("::merge_ranges::")).length, 5);
    assert.ok(suites[78].args.includes("continuation"));
    assert.ok(suites[78].expected.every(n => !n.includes("::slot_return::") && suites[79].expected.includes(n)));
    assert.deepEqual(suites[79].expected, suites[80].expected);
    assert.equal(suites[79].expected.filter(n => n.includes("::slot_return::")).length, 6);
    for (const n of [10, 13, 15, 17, 24, 26, 28, 31, 34, 37, 40, 42, 45, 47, 49, 52, 54, 57, 59, 62, 65, 68, 71, 73, 76, 79, 81, 83, 87, 89]) {
        assert.ok(suites[n].args.includes("compiler-trials"));
        assert.ok(suites[n + 1].args.includes("compiler-trials,diagnostics"));
    }
    assert.equal(suites[68].expected.filter(n => n.includes("::scan_fence::")).length, 5);
    assert.ok(suites[81].marker && suites[81].marker === suites[82].marker);
    assert.deepEqual(suites[81].expected, ["host::scan_fence::tests::warp_checks_the_submit_path_for_repeated_and_aliased_writes"]);
    assert.deepEqual(suites[81].expected, suites[82].expected);
    assert.deepEqual(suites[83].expected, suites[84].expected);
    assert.equal(suites[83].expected.filter(n => n.includes("::triangle_copies::")).length, 12);
    assert.equal(suites[83].expected.filter(n => n.includes("::blocks::tests::")).length, 5);
    assert.deepEqual(suites[85].expected, suites[22].expected);
    assert.ok(suites[85].marker && suites[85].marker === suites[22].marker);
    assert.ok(suites[85].args.includes("compiler-trials,diagnostics"));
    assert.ok(suites[86].args.includes("continuation"));
    assert.ok(suites[86].expected.every(n => !n.includes("::search::") && suites[87].expected.includes(n)));
    assert.deepEqual(suites[87].expected, suites[88].expected.slice(0, -1));
    assert.equal(suites[87].expected.filter(n => n.includes("::sendprep::search::")).length, 10);
    assert.equal(suites[87].expected.filter(n => n.includes("::sendprep::regions::")).length, 6);
    assert.ok(suites[88].expected.at(-1).endsWith("::comparison_keeps_original_writes_on_a_corrupted_link"));
    assert.deepEqual(suites[89].expected, suites[90].expected);
    assert.equal(suites[89].expected.filter(n => n.includes("::blobs::reads::")).length, 8);
    assert.equal(suites[89].expected.filter(n => n.includes("::blobs::tests::")).length, 14);
    assert.equal(suites[89].expected.filter(n => n.includes("::blobs::pending::")).length, 5);
    assert.ok(suites[92].args.includes("continuation"));
    assert.deepEqual(suites[92].expected, suites[89].expected.slice(0, 14));
    assert.deepEqual(suites[93].expected, suites[94].expected);
    assert.equal(suites[93].expected.filter(n => n.includes("::packed_reads::")).length, 5);
    assert.equal(suites[93].expected.filter(n => n.includes("::position_reads::")).length, 5);
    assert.ok(suites[94].args.includes("compiler-trials,diagnostics"));
    assert.match(suites[85].marker, /563 guarded dispatches including packed reads/);
    assert.deepEqual(suites[96].expected, suites[97].expected);
    assert.equal(suites[96].expected.filter(n => n.includes("::refresh_search::")).length, 7);
    assert.ok(suites[95].args.includes("continuation"));
    assert.deepEqual(suites[95].expected, suites[96].expected.slice(0, 8));
    assert.ok(suites[98].args.includes("continuation"));
    assert.deepEqual(suites[98].expected, suites[99].expected.slice(0, 4));
    assert.deepEqual(suites[99].expected, suites[100].expected);
    assert.equal(suites[100].expected.filter(n => n.includes("::build_order::")).length, 7);
    assert.ok(suites[100].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[101].expected, suites[102].expected);
    assert.deepEqual(suites[103].expected, suites[104].expected);
    assert.ok(suites[103].marker && suites[103].marker === suites[104].marker);
    assert.ok(suites[104].args.includes("compiler-trials,diagnostics"));
    assert.ok(suites[105].args.includes("continuation"));
    assert.deepEqual(suites[105].expected, suites[106].expected.slice(0, 1));
    assert.deepEqual(suites[106].expected, suites[107].expected);
    assert.ok(suites[107].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[108].expected, suites[109].expected.slice(0, 11));
    assert.deepEqual(suites[109].expected, suites[110].expected.slice(0, 21));
    assert.deepEqual(suites[110].expected, suites[111].expected);
    assert.equal(suites[110].expected.filter(n => n.includes("directslab::fit::")).length, 7);
    assert.ok(suites[109].args.includes("continuation"));
    assert.ok(suites[111].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[112].expected, suites[113].expected);
    assert.equal(suites[112].expected.filter(n => n.startsWith("barriers::copy_source_layout_tests::")).length, 2);
    assert.deepEqual(suites[112].expected, suites[114].expected.slice(0, 15));
    assert.deepEqual(suites[114].expected, suites[115].expected);
    assert.equal(suites[114].expected.filter(n => n.includes("barriers::search::tests::")).length, 6);
    assert.ok(suites[113].args.includes("continuation"));
    assert.ok(suites[115].args.includes("compiler-trials,diagnostics"));
    assert.equal(suites[40].expected.filter(n => n.includes("::mixed::tests::")).length, 3);
    assert.equal(suites[40].expected.filter(n => n.includes("::chunks::tests::")).length, 3);
    assert.match(suites[116].marker, /mixed and compact/);
    assert.ok(suites[40].expected.some(n => n.startsWith("barriers::repair_tests::")));
    assert.ok(suites[116].marker && suites[116].marker === suites[117].marker);
    assert.deepEqual(suites[116].expected, ["host::fed_prelude_tests::warp_checks_mixed_snapshot_repairs_and_replay"]);
    assert.ok(suites[117].args.includes("compiler-trials,diagnostics"));
    assert.ok(suites[118].args.includes("continuation"));
    assert.deepEqual(suites[118].expected, suites[119].expected.slice(0, 3));
    assert.deepEqual(suites[119].expected, suites[120].expected);
    assert.ok(suites[120].args.includes("compiler-trials,diagnostics"));
    assert.ok(suites[121].args.includes("continuation"));
    assert.deepEqual(suites[121].expected, suites[122].expected.slice(0, 5));
    assert.deepEqual(suites[122].expected, suites[123].expected);
    assert.ok(suites[123].args.includes("compiler-trials,diagnostics"));
    assert.ok(suites[125].args.includes("continuation"));
    assert.ok(suites[126].args.includes("diagnostics"));
    assert.deepEqual(suites[124].expected, suites[125].expected);
    assert.deepEqual(suites[124].expected, suites[126].expected);
    assert.equal(suites[124].expected.filter(n => n.includes("::replay27::")).length, 4);
    assert.equal(suites[124].expected.filter(n => n.includes("::loans::tests::")).length, 7);
    assert.ok(suites[124].expected.some(n => n.endsWith("a_failed_reservation_releases_once_and_can_keep_the_finished_peer")));
    assert.ok(suites[127].args.includes("continuation"));
    assert.ok(suites[129].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[128].expected, suites[129].expected);
    assert.ok(suites[127].expected.every(n => suites[128].expected.includes(n)));
    assert.ok(suites[130].marker && suites[130].marker === suites[131].marker);
    assert.deepEqual(suites[130].expected, suites[131].expected);
    assert.ok(suites[132].args.includes("continuation"));
    assert.ok(suites[134].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[133].expected, suites[134].expected);
    assert.ok(suites[132].expected.every(n => suites[133].expected.includes(n)));
    assert.ok(suites[135].marker && suites[135].marker === suites[136].marker);
    assert.deepEqual(suites[135].expected, suites[136].expected);
    assert.ok(suites[137].args.includes("compiler-trials"));
    assert.ok(suites[138].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[137].expected, suites[138].expected);
    assert.ok(suites[139].marker && suites[139].marker === suites[140].marker);
    assert.deepEqual(suites[139].expected, suites[140].expected);
    assert.ok(suites[141].args.includes("continuation"));
    assert.ok(suites[142].args.includes("compiler-trials"));
    assert.ok(suites[143].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[142].expected.slice(0, 13), suites[141].expected);
    assert.deepEqual(suites[142].expected, suites[143].expected);
    assert.ok(suites[144].args.includes("--test") && suites[144].args.includes("continuation"));
    assert.deepEqual(suites[144].expected, [
        "disk_formats", "translation_inputs", "pipeline_keys", "trial_root_inputs", "replacement_inputs",
    ]);
    assert.ok(suites[91].args.includes("diagnostics") && suites[91].args.includes("larp-hle"));
    assert.deepEqual(suites[1].expected.slice(0, 13), suites[91].expected);
    assert.equal(suites[91].expected.filter(n => n.includes("::inflate_cache::records::")).length, 4);
    assert.ok(suites[145].args.includes("continuation"));
    assert.ok(suites[146].args.includes("compiler-trials"));
    assert.ok(suites[147].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[146].expected.slice(0, 11), suites[145].expected);
    assert.deepEqual(suites[147].expected.slice(0, 20), suites[146].expected);
    assert.ok(suites[148].marker && suites[148].marker === suites[149].marker);
    assert.deepEqual(suites[148].expected, suites[149].expected);
    assert.ok(suites[150].args.includes("continuation"));
    assert.ok(suites[151].args.includes("compiler-trials"));
    assert.ok(suites[152].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[151].expected.slice(0, 18), suites[150].expected);
    assert.deepEqual(suites[151].expected, suites[152].expected);
    assert.ok(suites[153].args.includes("compiler-trials"));
    assert.ok(suites[154].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[153].expected, suites[154].expected);
    assert.deepEqual(suites[155].expected, suites[21].expected);
    assert.equal(suites[21].marker, "detile parity warp=true cases=198 writes=396");
    assert.equal(suites[155].marker, suites[21].marker);
    assert.ok(suites[156].args.includes("continuation"));
    assert.ok(suites[157].args.includes("compiler-trials"));
    assert.ok(suites[158].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[157].expected.slice(0, 9), suites[156].expected);
    assert.deepEqual(suites[157].expected, suites[158].expected);
    assert.ok(suites[159].marker && suites[159].marker === suites[160].marker);
    assert.deepEqual(suites[159].expected, suites[160].expected);
    assert.ok(suites[161].args.includes("compiler-trials"));
    assert.ok(suites[162].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[162].expected.slice(0, 6), suites[4].expected.filter(t => t.startsWith("draw::pipeline_holds::tests::")));
    assert.deepEqual(suites[162].expected.slice(6), suites[161].expected);
    assert.ok(suites[163].marker && suites[163].marker === suites[164].marker);
    assert.deepEqual(suites[163].expected, suites[164].expected);
    assert.ok(suites[165].args.includes("compiler-trials,diagnostics"));
    assert.ok(suites[165].expected.every(n => n.startsWith("trial_counts::bind_windows::tests::")));
    assert.ok(suites[166].args.includes("compiler-trials"));
    assert.ok(suites[167].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[166].expected, suites[167].expected);
    assert.ok(suites[166].expected.every(n => n.startsWith("texheap::budget_reads::tests::")));
    assert.ok(suites[168].marker && suites[168].marker === suites[169].marker);
    assert.deepEqual(suites[168].expected, suites[169].expected);
    assert.ok(suites[170].args.includes("continuation"));
    assert.ok(suites[171].args.includes("compiler-trials"));
    assert.ok(suites[172].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[171].expected.slice(0, 8), suites[170].expected);
    assert.deepEqual(suites[171].expected, suites[172].expected);
    assert.ok(suites[171].expected.slice(8).every(n => n.startsWith("host::release_steps::tests::")));
    assert.ok(suites[173].marker && suites[173].marker === suites[174].marker);
    assert.deepEqual(suites[173].expected, suites[174].expected);
    assert.ok(suites[175].args.includes("compiler-trials"));
    assert.ok(suites[176].args.includes("compiler-trials,diagnostics"));
    assert.deepEqual(suites[175].expected, suites[176].expected);
    assert.ok(suites[175].expected.every(n => n.startsWith("pipeline::make::prebind::list_tests::")));
    assert.ok(suites[177].marker && suites[177].marker === suites[178].marker);
    assert.deepEqual(suites[177].expected, suites[178].expected);
    assert.equal(suites.filter(s => s.marker).length, 43);
    assert.equal(plan().filter(s => s.kind === "build").length, 3);
});

test("Rust exit zero alone cannot pass", () => {
    for (const step of plan().filter(s => s.kind === "rust")) {
        const good = complete(step);
        for (const stdout of [
            "", good.stdout.replace(step.expected[0], "other::test"),
            good.stdout.replace(" ... ok", " ... ignored"),
            good.stdout.replace("0 failed", "1 failed"),
            good.stdout.replace("0 ignored", "1 ignored"),
            good.stdout.replace(/\d+ passed/, "0 passed"),
            good.stdout + "\n" + good.stdout,
            good.stdout + "\ntest " + step.expected[0] + " ... ok",
        ]) assert.throws(() => verify(step, { ...good, stdout }));
        if (step.marker) {
            for (const stderr of ["", "skipped", step.marker + " skipped", good.stderr + good.stderr]) {
                assert.throws(() => verify(step, { ...good, stderr }));
            }
        }
    }
});

test("reject every interrupted or failed process", () => {
    for (const step of plan()) {
        const good = step.kind === "rust" ? complete(step) : { status: 0 };
        for (const extra of [{ status: null }, { status: 1 }, { error: new Error() }, { signal: "SIGTERM" }]) {
            assert.throws(() => verify(step, { ...good, ...extra }));
        }
        if (step.kind === "build") assert.equal(verify(step, good), 0);
    }
});

test("Node suites must exercise all tests", () => {
    const steps = plan().filter(s => s.kind === "node");
    assert.deepEqual(steps.map(s => s.expected.length), [25, 13, 87, 23, 5]);
    function report(names) {
        const results = names.map((name, i) => "ok " + (i + 1) + " - " + name);
        return [...results, "# tests " + names.length, "# pass " + names.length,
            "# fail 0", "# cancelled 0", "# skipped 0", "# todo 0", ""].join("\r\n");
    }
    for (const step of steps) {
        const names = step.expected;
        const stdout = report(names);
        assert.equal(verify(step, { status: 0, stdout }), names.length);
        for (const bad of ["", stdout.repeat(2), report([]), report(names.slice(2)),
            report(["unexpected", ...names.slice(1)]), report([names[1], ...names.slice(1)]),
            stdout.replace(/# pass \d+/, "# pass 1"), stdout.replace("skipped 0", "skipped 1")]) {
            assert.throws(() => verify(step, { status: 0, stdout: bad }));
        }
    }
});

test("require Windows x64 and preserve a clean environment", () => {
    checkEnvironment("win32", "x64", { DXC: "compiler", RUSTUP_TOOLCHAIN: "toolchain" });
    assert.throws(() => checkEnvironment("linux", "x64", {}));
    assert.throws(() => checkEnvironment("win32", "arm64", {}));
    for (const key of ["larp_rt", "VODKA_TEST_JOINT", "Rustflags", "RUST_TEST_THREADS",
        "CARGO_BUILD_TARGET", "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUNNER"]) {
        const env = { [key]: "" };
        assert.throws(() => checkEnvironment("win32", "x64", env));
        assert.equal(env[key], "");
    }
});
