# Windows development

## Release identity

The base is the GPL-licensed VODKA 0.9.2 source at commit `330ec3044bb28214297d22537148ecd81efd78fd`. The new work covers rendering, resource reuse, the launcher update flow and the Windows patch tools. The source contains no game, game saves, compiled shader cache or private driver profile.

Build from a clean checkout. Use the version of Rust in `rust-toolchain.toml`, Visual Studio Build Tools for x64 C++, the Windows SDK, x64 DXC, Node.js 24 and pnpm 11. The installer and update wizard share `scripts/vodka-setup.nsi`. Use NSIS 3 with Modern UI 2. Put `makensis.exe` on PATH or set `MAKENSIS` to its full path for the updater. The updater also uses the .NET Framework 4.x compiler and Windows MSDelta. The development tools are unnecessary for installing the update.

## Engine and launcher

Use the pinned dependency versions in both Cargo lock files and the pnpm lock file. Clear `VODKA_LOCAL_PREVIEW` in the build shell. The Windows launcher checks the repository name and numeric ID (1514073119). A fork must change both constants in launcher/src-tauri/src/updater/github.rs before using its own update channel.

```powershell
$env:VODKA_LOCAL_PREVIEW = $null
.\scripts\check.ps1
.\scripts\tests\build-release.ps1
cargo test --locked -p larp --features continuation
cargo test --locked -p larp-gpu --features continuation
cargo test --locked -p larp-hle --features continuation
.\scripts\build-release.ps1
```

The normal Windows release build uses the `continuation` feature. The developer options for measuring alternative renderers are separate and should stay off for a release. Both executables carry the same commit prefix and UTC build stamp. Keep the corresponding replacement shaders and runtime files together. Run the full release gate and independent visual and motion comparisons before promoting a preview to stable.

## Build the 0.9.6 Windows release

The Windows performance package uses a separate, checked build option. Use a clean checkout with VODKA_LOCAL_PREVIEW unset, the release DXC and the x64 NSIS toolchain described below. Set VODKA_LAB_ASD_INCLUDE to the absolute build/native/include directory from [Microsoft.Direct3D.D3D12 1.620.2](https://www.nuget.org/packages/Microsoft.Direct3D.D3D12/1.620.2). The build checks d3d12.h, requires the native shader variants and mesh delivery bridge, and records the header digest. No private cache is required or distributed.

~~~powershell
.\scripts\build-release.ps1 -WindowsPerformance
~~~

The portable ZIP and installer share a build ID. Build the standalone updater against that ZIP with the pinned later 0.9.3 ZIP and four directories containing the other verified source pairs. Use the original files named vodka.exe and vodka-launcher.exe. Use a fresh output directory outside the checkout.

~~~powershell
$inputs = @{
    Universal = $true
    OriginalZip = $later093Zip
    Source092 = $original092
    Source093Early = $early093
    Source094 = $original094
    Source095 = $original095
    TargetZip = $releaseZip
    BuildId = $releaseBuildId
    Output = $newFolder
    TargetZipSHA256 = $zipHash
    EngineSHA256 = $engineHash
    LauncherSHA256 = $launcherHash
}
.\scripts\windows-update\Build-Update.ps1 @inputs
~~~

Publish the single verified wizard as VODKA-0.9.3-to-0.9.6.exe alongside vodka-win64.zip, VODKA-Setup.exe and SHA256SUMS.txt. This legacy filename lets the earliest 0.9.3 client discover it. Check the hashes against the public GitHub asset digests. Keep all source fixtures, test folders and build logs private.

## Test the 0.9.4 source preview

See the [pipeline comparison](development/continuation-map.md) for the controlled experiment and [portable build guide](development/local-preview.md) for an isolated package. A local package is unsuitable for the stable update channel. Retain the verified update checks and version policy for any future stable build.

## Build the 0.9.3 to 0.9.4 update wizard

The [previous wizard source](https://github.com/atomicnuke373-stack/VODKA/tree/v0.9.3/scripts/windows-update) stays with the 0.9.3 release. Use a clean checkout and keep all outputs in a new private folder outside any installation. The first launcher requires an x64 wizard. In a Windows PowerShell build session run `$env:MAKENSIS = & .\scripts\windows-update\Stage-Nsis.ps1 -Directory (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))` to stage the pinned NSIS 3.13 compiler with its matching [Debian x64 stubs](https://packages.debian.org/sid/all/nsis-common/filelist). This step only affects the build.

The wizard checks the two source files against one known 0.9.3 pair. It keeps the exact originals for rollback. It derives the same compression dictionary from both supported engines by omitting their build stamps and debug metadata in a private copy. It verifies the dictionary before reconstructing the engine and verifies both output files. The replacement launcher is compressed once for both paths. The wizard needs no network access after download.

The builder needs two Windows ZIPs. Players only need the finished update EXE for this route.

1. Use the original [0.9.3 Windows ZIP](https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.3/vodka-win64.zip). The builder pins the 27,690,955-byte archive to SHA-256 `9cd6972e179df46c66efd991f93a2c70c234298c06d9c48804317a13bd427f99`. A source ZIP or an installed folder cannot stand in for it.
2. Build the 0.9.4 Windows ZIP with the release process above. Keep the matching build ID, archive digest and both executable digests from independent verification. Do not use a portable local build.
3. Run the input checks and isolated update tests. Use a new output folder for each run.

```powershell
$inputs = @{
    OriginalZip = $original093
    TargetZip   = $candidate094
    BuildId     = $targetBuildId
}
.\scripts\windows-update\Build-Update.ps1 @inputs -Output $testFolder -Preview
```

`PreviewOnly.exe` accepts only the silent, marked test fixture. After reviewing the candidate hashes and passing the release checks, build the interactive wizard from the same inputs.

```powershell
$verified = @{
    TargetZipSHA256 = $verifiedArchive
    EngineSHA256    = $verifiedEngine
    LauncherSHA256  = $verifiedLauncher
}
.\scripts\windows-update\Build-Update.ps1 @inputs @verified -Output $releaseFolder
```

The builder compares the inventories and all 184 shader files. Only the two programs and the top-level README and changelog may differ. The wizard changes just the programs, so installed documentation stays as it was. Any other change requires a new packaging review. The delta builder reconstructs each target and checks it byte for byte. It rejects a wizard as large as the target ZIP.

The shared setup UI uses a separate `VODKA rollback 0.9.3` folder. It offers a restore only after verifying both backup files. A fresh installation or an in-app update alone does not create a wizard backup. The tests exercise interrupted updates, locked files, recovery, rollback and preservation of the earlier 0.9.2 backup. Inspect the interactive UI separately on a disposable installation. Retain the prior wizard for restoring the older pair. Never publish the build directory, local fixtures or a test-only wizard.

The intended Windows assets are `VODKA-0.9.3-to-0.9.4.exe`, `vodka-win64.zip` and `SHA256SUMS.txt` with their matching tagged source. After building, verify each final asset digest and include both file hashes in the release checksums. The updater EXE and the launcher ZIP are separate distribution routes.

## Windows candidate on GitHub

[Build-Candidate.ps1](../scripts/windows-update/Build-Candidate.ps1) is a manual build command for GitHub-hosted Windows x64 workers in this repository. It refuses a self-hosted worker, an unreviewed checkout, a portable launcher or a different repository. It requires a clean checkout of one exact 40-character commit and Node 24. Both stages select Windows SDK 10.0.26100.0 x64 DXC and report its digest. Use two fresh workers in order and check out that same commit on both. Use only read access to the repository and disable persisted checkout credentials.

1. Run `Build-Candidate.ps1 -Stage Checks -Revision $revision`. This runs the offline parser, package tests, runtime and launcher suites, plus the continuation tests.
2. After the checks pass, run `Build-Candidate.ps1 -Stage Package -Revision $revision`. The package stage verifies the 0.9.3 ZIP, builds both Windows programs, makes and checks the two-file wizard, and tests the launcher's rollback and retry against both pairs. A filtered test run with zero matching tests is an error.
3. Retain only the three files in `$env:RUNNER_TEMP\vodka-0.9.4-candidate` for candidate distribution. The full setup and temporary input folders stay on the disposable worker. Check the SHA-256 values against the job log. Keep the commit, build ID and matching build outputs together.

This command has no release credentials and cannot change what installed launchers offer. A job artifact is a test candidate. Keep hardware evidence private and run the [release checks](development/shader-cache.md#release-evidence) against the exact candidate. Check the UI and warm restart on supported hardware and perform [visual and performance comparisons](development/performance.md) before promotion. Avoid rebuilding after testing. A rebuild creates a different build ID.

## In-app release format

Use a canonical `vMAJOR.MINOR.PATCH` tag. The launcher accepts the original `vodka-win64.zip` asset, requires the GitHub SHA-256 digest and size, and checks both build IDs and the Windows launcher version before replacement. A preview remains opt-in. Only a published stable release can be offered by the built-in updater.

Test a built archive from the source root with the following commands. The test simulates a failed restart and a successful retry without launching the programs.

```powershell
$env:VODKA_TEST_UPDATE_ZIP = (Resolve-Path .\dist\vodka-win64.zip).Path
cargo test --manifest-path launcher\src-tauri\Cargo.toml --locked -- --ignored verified_forward_fixture_can_restart_or_roll_back
```
