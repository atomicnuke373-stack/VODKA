# Windows development

## Release identity

The base is the GPL-licensed VODKA 0.9.2 source at commit `330ec3044bb28214297d22537148ecd81efd78fd`. The new work covers rendering, resource reuse, the launcher update flow and the Windows patch tools. The source contains no game, game saves, compiled shader cache or private driver profile.

Build from a clean checkout. Use the version of Rust in `rust-toolchain.toml`, Visual Studio Build Tools for x64 C++, the Windows SDK, x64 DXC, Node.js 24 and pnpm 11. The installer target also uses NSIS. The updater build uses the .NET Framework 4.x compiler and Windows MSDelta. The development tools are unnecessary for installing the update.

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

## Build the incremental updater

Start with the supported, unchanged Windows 0.9.2 package and a verified 0.9.3 release. Use a separate output directory. Keep the original and target files available throughout. Supply the full matching build stamp and both SHA-256 values from the reviewed release inventory.

```powershell
.\scripts\windows-update\Build-Update.ps1 -Original $oldFolder -Target $releaseFolder -BuildId $targetBuildId -Output $newFolder -EngineSHA256 $verifiedEngine -LauncherSHA256 $verifiedLauncher
```

This compiles the patcher from source, creates two deltas and runs its fixture tests. A local developer can pass `-Preview` in place of the verified hashes to produce a test-only artifact. Keep intermediate build files private. Publish only the final updater with its SHA-256 and the exact corresponding source including these build scripts.
