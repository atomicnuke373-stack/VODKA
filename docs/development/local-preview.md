# Portable preview packaging

This guide covers the separate local development package. The launcher in this package deliberately has no public update channel. Keep the portable copy and its saves separate from installed copies.

Start in a clean Windows checkout with the [build prerequisites](../build-windows.md). Use a fresh output directory and Python 3.11 or later for the tests. Use a dedicated shell so the local build variable cannot affect a later release.

```powershell
$env:VODKA_LOCAL_PREVIEW = '1'
python -I -B scripts/tests/test_package_preview.py
if ($LASTEXITCODE -ne 0) { throw "Packaging checks failed" }
.\scripts\build-release.ps1 -SkipInstaller
python -I -B scripts/package_preview.py
if ($LASTEXITCODE -ne 0) { throw "No portable preview was produced" }
```

The packager checks the two build IDs, version, local launcher marker, shader inventory and archive layout. It rejects an existing destination. Keep the original ZIP, checksums and corresponding revision together for verification. Never upload a local package as the stable launcher update. For release builds, use the [Windows release process](../build-windows.md) in a separate clean checkout.
