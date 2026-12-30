# SPDX-License-Identifier: GPL-3.0-or-later
# A foreground Windows build on a disposable GitHub-hosted runner.
# No installer, launcher or game is opened on the operator's computer.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Checks', 'Package')][string]$Stage,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9a-f]{40}\z')][string]$Revision
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Set-StrictMode -Version Latest

if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or
    $env:RUNNER_OS -cne 'Windows' -or $env:RUNNER_ARCH -cne 'X64' -or
    $env:GITHUB_REPOSITORY_ID -cne '1514073119' -or
    $env:GITHUB_REPOSITORY -cne 'atomicnuke373-stack/VODKA' -or
    $env:GITHUB_EVENT_NAME -cne 'workflow_dispatch' -or
    ![Environment]::Is64BitProcess -or !$env:RUNNER_TEMP) {
    throw 'Use the manual 0.9.4 build on a GitHub-hosted Windows x64 runner.'
}
if ([Environment]::GetEnvironmentVariables().Contains('VODKA_LOCAL_PREVIEW')) {
    throw 'The portable launcher has no public update channel.'
}

function Invoke-RequiredCommand([string]$Tool, [string[]]$Arguments) {
    $global:LASTEXITCODE = $null
    & $Tool @Arguments
    if ($null -eq $global:LASTEXITCODE -or $global:LASTEXITCODE -ne 0) {
        throw "$Tool failed with status $global:LASTEXITCODE."
    }
}

function Get-VerifiedDigest([string]$File) {
    if (!(Test-Path -LiteralPath $File -PathType Leaf)) { throw "Missing $File" }
    return (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}

$repo = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\..')).FullName
if ($repo -ne (Get-Item -LiteralPath $env:GITHUB_WORKSPACE).FullName) {
    throw 'Check out the reviewed source at the workspace root.'
}
Set-Location -LiteralPath $repo
$head = Invoke-RequiredCommand 'git.exe' @('rev-parse', 'HEAD')
$dirty = Invoke-RequiredCommand 'git.exe' @('status', '--porcelain=v1', '--untracked-files=all')
if ($head -cne $Revision -or $dirty) { throw 'The checkout differs from the reviewed source.' }
$version = (Get-Content -LiteralPath 'launcher\package.json' -Raw | ConvertFrom-Json).version
if ($version -cne '0.9.4') { throw 'This builder only accepts 0.9.4.' }

# Run the suites sequentially and preserve the release code generation profile.
# Use the compiler named by v072_cache_compat on both workers.
$kits = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin'
$env:DXC = Join-Path $kits '10.0.26100.0\x64\dxc.exe'
if (!(Test-Path -LiteralPath $env:DXC -PathType Leaf)) {
    throw 'The Windows 10.0.26100.0 x64 shader compiler is required.'
}
Write-Host "DXC SHA-256 $(Get-VerifiedDigest $env:DXC)"
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_TERM_COLOR = 'never'
$env:CARGO_TARGET_DIR = Join-Path $env:RUNNER_TEMP 'vodka-target'
$env:COREPACK_ENABLE_AUTO_PIN = '0'
$env:COREPACK_ENABLE_DOWNLOAD_PROMPT = '0'
$env:PNPM_UPDATE_NOTIFIER = 'false'
$env:npm_config_update_notifier = 'false'
$node = Invoke-RequiredCommand 'node.exe' @('--version')
if ($node -cnotmatch '^v24\.') { throw 'The launcher needs Node 24 for this build.' }
$tools = Join-Path $env:RUNNER_TEMP 'vodka-tools'
Invoke-RequiredCommand 'npm.cmd' @('install', '--global', '--prefix', $tools, '--ignore-scripts',
    '--no-fund', '--no-audit', 'pnpm@11.29.1')
$env:PATH = "$tools;$env:PATH"
$pnpm = Invoke-RequiredCommand (Join-Path $tools 'pnpm.cmd') @('--version')
if ($pnpm -cne '11.29.1') { throw 'Unexpected pnpm version.' }
Invoke-RequiredCommand 'rustup.exe' @('toolchain', 'install', '1.98.1-x86_64-pc-windows-msvc',
    '--profile', 'minimal', '--component', 'clippy', '--component', 'rustfmt', '--no-self-update')
$env:RUSTUP_TOOLCHAIN = '1.98.1-x86_64-pc-windows-msvc'
$rust = Invoke-RequiredCommand 'rustc.exe' @('--version', '--verbose')
if ($rust -cnotcontains 'release: 1.98.1' -or $rust -cnotcontains 'host: x86_64-pc-windows-msvc') {
    throw 'Unexpected Rust toolchain.'
}

if ($Stage -eq 'Checks') {
    # Use a fresh path without a short-name alias. Windows model path tests
    # deliberately reject non-canonical paths. WARP is test-only and must
    # satisfy the same D3D12 checks as a hardware adapter. The test process
    # shares one graphics host, so keep its GPU fixtures sequential.
    $testTemp = Join-Path $env:RUNNER_TEMP 'vodka-tests'
    $null = New-Item -Path $testTemp -ItemType Directory
    $env:TMP = $testTemp
    $env:TEMP = $testTemp
    $env:RUST_TEST_THREADS = '1'
    $env:RUST_BACKTRACE = '1'
    $env:VODKA_TEST_WARP = '1'
    Invoke-RequiredCommand 'node.exe' @('--test', 'scripts/tests/pipeline-stalls.test.mjs')
    Invoke-RequiredCommand 'python.exe' @('-I', '-B', 'scripts/tests/test_package_preview.py')
    Invoke-RequiredCommand 'powershell.exe' @('-NoProfile', '-NonInteractive', '-File', 'scripts\tests\build-release.ps1')
    Invoke-RequiredCommand 'cargo.exe' @('test', '--locked', '--lib', '-p', 'larp-gpu', '--',
        '--exact', '--nocapture',
        'dlss::nr::runtime::tests::ordinary_local_model_is_pinned_and_still_requires_a_signature',
        'resource::idle::tests::only_noted_idle_copies_lower_and_next_use_raises_once',
        'rr::tests::gather_clears_stale_gap_even_when_rr_is_off')
    & .\scripts\check.ps1
    foreach ($crate in @('larp', 'larp-gpu', 'larp-hle')) {
        Invoke-RequiredCommand 'cargo.exe' @('test', '--locked', '-p', $crate, '--features', 'continuation')
    }
    Write-Host 'Source, launcher, continuation and packaging checks passed.'
    return
}

$env:MAKENSIS = & (Join-Path $PSScriptRoot 'Stage-Nsis.ps1') -Directory (Join-Path $env:RUNNER_TEMP 'vodka-nsis')
if (!(Test-Path -LiteralPath $env:MAKENSIS -PathType Leaf)) { throw 'NSIS 3 is missing.' }
$old = Join-Path $env:RUNNER_TEMP 'original-0.9.3.zip'
$download = 'https://github.com/atomicnuke373-stack/VODKA/releases/download/v0.9.3/vodka-win64.zip'
if (Test-Path -LiteralPath $old) { throw 'Use a fresh worker.' }
Invoke-WebRequest -UseBasicParsing -Uri $download -OutFile $old
$baseDigest = '9cd6972e179df46c66efd991f93a2c70c234298c06d9c48804317a13bd427f99'
if ((Get-Item -LiteralPath $old).Length -ne 27690955 -or (Get-VerifiedDigest $old) -cne $baseDigest) {
    throw 'Unexpected original Windows release.'
}

$buildId = $Revision.Substring(0, 12) + '-' + [DateTime]::UtcNow.ToString('yyyyMMddHHmmss')
& .\scripts\build-release.ps1 -BuildId $buildId
$zip = (Get-Item -LiteralPath 'dist\vodka-win64.zip').FullName
$zipHash = Get-VerifiedDigest $zip
$setupHash = Get-VerifiedDigest 'dist\VODKA-Setup.exe'
$originalSums = @(Get-Content -LiteralPath 'dist\SHA256SUMS.txt')
if ($originalSums.Count -ne 2 -or $originalSums[0] -cne "$zipHash  vodka-win64.zip" -or
    $originalSums[1] -cne "$setupHash  VODKA-Setup.exe") { throw 'Packager verification failed.' }

# Bind the independent extracted pair to the verified ZIP and staged originals.
$patchDir = Join-Path $env:RUNNER_TEMP 'vodka-wizard'
$engineHash = Get-VerifiedDigest 'dist\vodka-win64\vodka.exe'
$launcherHash = Get-VerifiedDigest 'dist\vodka-win64\vodka-launcher.exe'
$inputs = @{
    OriginalZip = $old
    TargetZip = $zip
    Output = $patchDir
    BuildId = $buildId
    TargetZipSHA256 = $zipHash
    EngineSHA256 = $engineHash
    LauncherSHA256 = $launcherHash
}
& .\scripts\windows-update\Build-Update.ps1 @inputs
$patchName = 'VODKA-0.9.3-to-0.9.4.exe'
$patch = Join-Path $patchDir $patchName
$patchHash = Get-VerifiedDigest $patch

# The launcher applies the candidate to a temporary copy. The restart
# callback fails once and succeeds once. Never open the game or its UI.
$env:VODKA_TEST_UPDATE_ZIP = $zip
$env:VODKA_TEST_UPDATE_PAIRS = Join-Path $patchDir 'build'
$testName = 'updater::github::tests::verified_forward_fixture_can_restart_or_roll_back'
try {
    if (!(Test-Path -LiteralPath (Join-Path $env:VODKA_TEST_UPDATE_PAIRS 'source-0.9.3\vodka.exe') -PathType Leaf)) {
        throw 'The verified original pair is missing.'
    }
    $result = @(Invoke-RequiredCommand 'cargo.exe' @(
        'test', '--manifest-path', 'launcher/src-tauri/Cargo.toml', '--locked',
        '--', '--ignored', '--exact', $testName, '--nocapture', '--test-threads=1'
    ))
    $result | ForEach-Object { Write-Host $_ }
    $testLog = $result -join [Environment]::NewLine
    if ($testLog -notmatch 'test result: ok\. 1 passed;' -or
        $testLog -notmatch 'Verified original, rollback and final executable pairs\.') {
        throw 'The installed-version launcher check did not run to completion.'
    }
} finally {
    $env:VODKA_TEST_UPDATE_ZIP = $null
    $env:VODKA_TEST_UPDATE_PAIRS = $null
}

$dirty = Invoke-RequiredCommand 'git.exe' @('status', '--porcelain=v1', '--untracked-files=all')
if ($dirty) { throw 'Build changed tracked or unignored files.' }
$delivery = Join-Path $env:RUNNER_TEMP 'vodka-0.9.4-candidate'
if (Test-Path -LiteralPath $delivery) { throw 'An earlier candidate exists.' }
$null = New-Item -ItemType Directory -Path $delivery
$publishedZip = Join-Path $delivery 'vodka-win64.zip'
$publishedPatch = Join-Path $delivery $patchName
[IO.File]::Copy($zip, $publishedZip, $false)
[IO.File]::Copy($patch, $publishedPatch, $false)
if ((Get-VerifiedDigest $publishedZip) -cne $zipHash -or
    (Get-VerifiedDigest $publishedPatch) -cne $patchHash -or
    (Get-VerifiedDigest $old) -cne $baseDigest) {
    throw 'One of the inputs or deliverables changed during verification.'
}
$rows = @("$zipHash  vodka-win64.zip", "$patchHash  $patchName")
[IO.File]::WriteAllLines((Join-Path $delivery 'SHA256SUMS.txt'), [string[]]$rows, [Text.Encoding]::ASCII)
Write-Host "Candidate build $buildId from $Revision"
$rows | ForEach-Object { Write-Host $_ }
Write-Host 'Hardware checks and release approval remain separate.'
