# VODKA 0.9.4 for Windows

**Already on 0.9.3?** Close the game, open the regular VODKA launcher and select **Check for updates**. Wait for the verified download. Select **Update** to review the notes and use the option your launcher shows.

- **Open updater** closes the launcher and starts the Windows wizard. Confirm the existing VODKA folder and choose **Continue**, then **Finish**.
- **Update & Restart** installs the package directly and reopens VODKA.

Check that the launcher shows **0.9.4**. If GitHub temporarily limits requests, wait before retrying or use the wizard below.

The [Windows release](https://github.com/atomicnuke373-stack/VODKA/releases/tag/v0.9.4) also includes a standalone [0.9.3 to 0.9.4 update wizard](https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.4/VODKA-0.9.3-to-0.9.4.exe). Choose one update method. For the wizard, close both the game and the launcher and select the original VODKA folder. The wizard checks both programs, keeps a separate 0.9.3 rollback copy and preserves any older 0.9.2 backup. Run the same wizard again to restore its backup. The in-app updater uses its own recovery process.

## Optional mods

**Mods → Browse mods** includes 15 mods and three tools from GitHub. Search by name or author and click a picture for a description, requirements and available files. Choose **Install**, check the destination and confirm. VODKA puts supported files in the right native, plugin or script folder. The update itself installs no mods.

**Installed** keeps the original switches and profiles alongside repair and removal controls. **Mod tools** lists VISE Runner, ViceHook and Phone Kit. VISE starts disabled and includes ViceHook support. Choose one loader. Third-party mods can run code when you play. Install only downloads you trust.

**Sources → Add default sources** adds two optional sites. You can also add a public GitHub repository. Some publishers require a manual download. VODKA now groups repeated mod checks and shows a retry time when GitHub reports a temporary limit. Read the [catalog guide](launcher/MOD-CATALOG.md) and [credits for the Tequila source adapters](docs/development/mod-catalog.md).

## DirectX 12 on Windows

Developers can test preparing selected graphics pipelines at startup to investigate hitches when the game first uses them. A second experiment measures whether threads can resume sooner after the first use. Both are opt-in. The normal launch keeps your graphics settings, ray tracing, shadows, resolution and shader cache. No additional runtime is required.

This build does not ship a driver-specific database for [Microsoft Advanced Shader Delivery](https://microsoft.github.io/DirectX-Specs/d3d/ExplicitPSDBs.html). The [experiment guide](docs/development/continuation-map.md) explains the distinction. In-game visuals, warm restarts and FPS on this exact build remain unverified. VODKA is an independent continuation of skuza's 0.9.2 release.

## Updating an existing 0.9.2 installation to 0.9.3

The original 0.9.2 launcher checks the previous update service. Run the VODKA update wizard once to switch to this GitHub channel.

[Download the Windows update](https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.3/VODKA-0.9.2-to-0.9.3.exe) or [view the release and checksums](https://github.com/atomicnuke373-stack/VODKA/releases/tag/v0.9.3). Close the game and launcher, select your existing VODKA folder and choose **Continue**. The wizard verifies both original 0.9.2 files and keeps a rollback copy. On the last page, leave **Launch VODKA** checked to open 0.9.3.

You only need the EXE for this update. See [compatibility and rollback](docs/update-windows.md). The wizard leaves settings, saves and shader caches in place. For future stable releases, use **Check for updates** in the launcher, review the changes, then select **Update & Restart**.

## Performance and compatibility

The 0.9.3 release reuses previously checked work in command recording and data reads. Rendering choices also depend on the selected adapter, driver, active settings and the shader code available at run time. A failed compatibility check keeps the regular path. The update does not turn down graphics settings or install mods. Performance varies by machine and scene.

The original hardware requirements still apply. AMD support remains experimental. Performance on 8 GB cards has not been verified. A lower resolution may help on smaller cards. No specific frame rate is guaranteed.

## Source and verification

[Build notes](docs/build-windows.md) cover the runtime, launcher and updater. The source archives on the release page are for development. Users with a compatible installation only need the updater. [Changes and earlier release notes](CHANGELOG.md) document this continuation and the upstream releases.

## License and credits

VODKA is licensed under **GPL-3.0-or-later**. Third-party source retains its upstream notices. Publish each binary release alongside equivalent access to the complete corresponding source for that exact build at no additional charge, including its build scripts, shader sources, and launcher sources when applicable. See [LICENSE](LICENSE) and [GPLv3 section 6](https://www.gnu.org/licenses/gpl-3.0.html#section6).

- **VIctory**, by Marvisak and contributors, provides the original Xbox Series compatibility layer. [VIctory](https://github.com/Marvisak/VIctory).
- **XCL**, by ivall and contributors, served as a reference for title behavior. The resulting fixes were written in VIctory's code. [XCL](https://github.com/ivall/xcl).
- **[@frizzynero](https://github.com/nerofrizzy)** (GitHub nerofrizzy) contributed the ideas and implementation behind the shader cache write fallback and opt-in sun-shadow tile packing adapted from [Whiskey v0.1.1](https://github.com/nerofrizzy/Whiskey/releases/tag/v0.1.1).
- **[oVolkra](https://github.com/skuza-oss/vodka/pull/991)** corrected the layout of 3D texture mip levels across depth blocks in VODKA and [LarpCity](https://github.com/larpcity/larp/pull/4123).
- **[wh0am-i](https://github.com/skuza-oss/vodka/pull/1314)** contributed the design for retaining warm pipeline lists across configurations.
- **[borxR](https://github.com/skuza-oss/vodka/pull/1324)** contributed save read size checks.
- **[YCX81](https://github.com/skuza-oss/vodka/pull/1327)** contributed launcher diagnostics for fatal missing imports.
- **[CreativeNa](https://github.com/skuza-oss/vodka/issues/1323)** reported a compiler compatibility problem in two replacement shaders.
- **[VGLALALA](https://github.com/VGLALALA/vodka-rdna/pull/63)** identified five pixel shaders for the optional Radeon discard workaround.
- **[joshdude/PengVIn](https://git.gtahub.st/joshdude/PengVIn)** (GPL-3.0-or-later) provided the basis for Linux PCIe and Resizable BAR diagnostics, log search that ignores ANSI escape sequences, and the sharded texture layout cache.
- **[larp-more-better](https://github.com/larp-more-better/larp-more-better)** (GPL-3.0-or-later): **EmanuelErnesto** provided single-pass mip-0 detiling and direct plain-file DirectStorage reads (larp-more-better PR #219). VODKA also adapted v0.6.3's small-buffer packing, streaming category floors and graphics presets (the latter also from recompdev/tequila v0.3.0, `49973e7`). Later ports include resource cleanup, frame timing and descriptor waits from v0.8.0.
- **[larpalpatin/LarpCeption](https://github.com/larpalpatin/LarpCeption)** v2 (REA's `super4-gpu-only`, `35bfab6`, GPL-3.0-or-later) originated dynamic LPT scheduling with ready-phase hoisting, the lighting splits and the phase 11 scene/water/SSR split. VODKA adapted this work via **[cuddlyblanket/larp-frontier](https://git.gtahub.st/cuddlyblanket/larp-frontier)** and larp-more-better. See [Frontier's credits](https://git.gtahub.st/cuddlyblanket/larp-frontier/src/commit/2d1a38811dfb9806b04db75a51a4eaf5ba389fcc/CREDITS.md).
- **[mythical](https://git.gtahub.st/cuddlyblanket/larp-frontier/commit/96e6ddc141e05df91d8282e8d45e2327834d3d66)** wrote the screen-space reflection ray pre-pass and idle LDS read rules in larpcity/larp #4059 (GPL-3.0-or-later). VODKA adapted the rules in `whole.rs` and `idle_lds_reads.rs` via Frontier, SousaTrashBin/larp (`959b4f0`) and [VGLALALA/vodka-rdna #39](https://github.com/VGLALALA/vodka-rdna/pull/39).
- **[MrEikka/jaxe](https://git.gtahub.st/MrEikka/jaxe)** provided the XeSS frame generation port's source (`crates/jaxe-gpu/src/xefg.rs`, GPL-3.0), cube range checks via ByBogdy and half-float rounding and tests (`735b23a27d`, ported by @notgoodatstocks in #4879).
- **[ka1qux/Clancy](https://github.com/ka1qux/clancy-larp)** provided the translation manifest framework, per-profile output digests and script frame layout. **LinkoArts** contributed the entity search recovery used by the script guard.
- **[megafist-dragon](https://github.com/skuza-oss/vodka/pull/468)** contributed local shadow rules via recompdev/tequila. [Frontier credits affluentlizard](https://git.gtahub.st/cuddlyblanket/larp-frontier/commit/d46b4937e5addbca2390cfe41917d8e7376a2a9c) for its related plain-visibility shadow atlas fix. VODKA packs visibility and class together and uses the filter normalization from [Zedjones](https://github.com/skuza-oss/vodka/pull/4057).
- **[iws322112](https://github.com/larpcity/larp/pull/183)** contributed the facial animation shader adapted via lucasreis1 and vodka-rdna #51.
- **[geektechniquestudios](https://github.com/larpcity/larp/pull/2998)** developed the fog tile bounds fix, ported to VODKA by **[rinsrevenge](https://github.com/skuza-oss/vodka/pull/404)**.
- **Darner**, by TrustNo1 and contributors, provided mouse and keyboard bindings, 1:1 mouse look, map and menu hooks, and post-processing shader/hook strips (`depth_of_field`, `vignette`, `aim_vignette`, `dark_edges`, originally by way of VIda and ZiZc3's VI-Patch) ported from `v2026.12.04.01`. Darner also provided the benchmark baseline. [Darner](https://git.gtahub.st/TrustNo1/Darner).
- **larp (CNF build)** and its contributors provided the direct source base for this fork. Upstream author [roystonfernz21](https://github.com/roystonfernz21).
- **Community Enhanced larp** (`gamingwithhomie/larp`) and its contributors provided several ported correctness, stability, performance, and screen-effect toggles (save recovery, indirect-record validation, BC7 dictionary decoding, GPU buffer sync/readback, `Wait32BitValueX` mask, Chapter 1 hang fix, upload deduplication, VRAM/RT/query optimizations, and PR #591 screen-effect wiring). [gamingwithhomie/larp](https://github.com/gamingwithhomie/larp).
- **VI-Ultrawide**, by outcome, provides ultrawide and any-resolution support with a scaled HUD (v0.1.9, built in as `crates/larp-ultrawide`). [outcome/VI-Ultrawide](https://github.com/outcome/VI-Ultrawide).
- **Universal MFG-Unlocker** (`dashdogy/MFG-Unlocker`), downloaded on demand with pinned SHA-256 verification by the launcher and `scripts/get-runtimes.ps1`, unlocks native Streamline DLSS Frame Generation on RTX 20/30/40 GPUs. [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker).
- **OceanDrive**, by SpaYco and contributors (GPL-3.0), provided async depth-tested geometry / depth-only / shadow / quad-mask PSO compilation, slow PSO stall diagnostics, Series S native TAAU upscaler fallback, and automatic NVIDIA shader-heap profile setup. [OceanDrive](https://oceanport.site/SpaYco/OceanDrive).
- **Upstream `larpcity/larp`** contributors (GPL-3.0-or-later) provided dozens of ported CPU/GPU/DXR/shader/correctness improvements integrated across `v0.3.0`–`v0.4.0` (including `#930`, `#1017`, `#1092`, `#1127`, `#1140`, `#1400`, `#1403`, `#1418`, `#1432`, `#1436`, `#1437`, `#1444`, `#1447`, `#1459`, `#1465`, `#1477`, `#1526`, `#1549`, `#1585`, `#1640`, `#1679`, `#1684`, `#1700`, `#1712`, `#1713`, `#1716`, `#1717`, `#1719`, `#1735`, `#1755`, `#1769`, `#1774`, `#1818`, `#1820`, `#1837`, `#1860`, `#1864`, `#1874`, `#1965`, `#2458`, `#3096`, `#3121`, `#3145`, `#3251`, `#3531`). [larpcity/larp](https://github.com/larpcity/larp).
- **GIMZZY** (`GimzzyLarpSrcV3.0.0`, GPL-3.0-or-later) provided the audio crackling fix suite (MMCSS `"Pro Audio"` + `THREAD_PRIORITY_TIME_CRITICAL`, x86_64 MXCSR FTZ+DAZ denormal flushing, 60 ms XMA decoded-ahead lead buffer, pooled XMA/Opus buffers, non-blocking refill, 50 ms dry-hold), RAM/VRAM leak & settle-hitch cures (`drivercache` NVIDIA DXCache working-set trimmer, `sweepfree`, `cardwait`, placed-view shape ring & descriptor normalization), GPU overlap/RT improvements (`sendprep`, `placeline`, `LARP_RT_FAST_TRACE`), and `larp-shader` passes (`meshexact`, `interphigh`, `f16native`).
- **[Chris346logo/dualsense-ps5-parity](https://github.com/Chris346logo/dualsense-ps5-parity)** 1.3 (GPL-3.0-or-later) provided the DualSense haptics, controller speaker, engine haptics, rumble and trigger work.
- **twinsticks** integrated and extended it for VODKA: Bluetooth haptics, touchpad, light bar, button remapping, prompts that follow the device in use and the low-memory reservation.
- **lobomfz** documented the light bar's effect target and the haptics mix group (VIctory-xmem #273). **vingt-2/dualsense-companion** (MIT), **egormanga/SAxense** and **Nielk1's TriggerEffectGenerator** informed the Bluetooth audio and trigger formats.
- **DropItLikeItsHot** (DILIH, `RicerBoy/DropItLikeItsHot`, GPL-3.0-or-later) provided `LARP_FILLED_LEVELS` (`#764`) and `DILIH_CULL_FIRST` (`cullwatch`), ported as `cullfirst` (`LARP_CULL_FIRST`) to wait for depth-pyramid and culling pipelines.
- **MiniXS** (`Androtim/MiniXS`, GPL-3.0-or-later) and **Boxon** (`CaullenOmdahl/Boxon`, GPL-3.0-or-later) provided the `descriptor::remake` / `with_host_or_pending` fixes (`#469`/`#471`) and 64-way address-striped `watch.rs` + 4 KiB dirty tracking + 2 MiB `cold_skip` + hybrid `frame.rs` spin-sleep + dynamic MMCSS `"Games"` worker boost (`MiniXS #482`).
