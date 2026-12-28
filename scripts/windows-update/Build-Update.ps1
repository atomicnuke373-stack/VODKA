# SPDX-License-Identifier: GPL-3.0-or-later
# Run on Windows x64, after building and verifying the matching engine and launcher.
[CmdletBinding(DefaultParameterSetName='Test')]
param(
    [Parameter(Mandatory)][string]$Original,
    [Parameter(Mandatory)][string]$Target,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9a-f]{12}-[0-9]{14}\z')][string]$BuildId,
    [Parameter(Mandatory)][string]$Output,
    [Parameter(Mandatory, ParameterSetName='Test')][switch]$Preview,
    [Parameter(Mandatory, ParameterSetName='Verified')][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$EngineSHA256,
    [Parameter(Mandatory, ParameterSetName='Verified')][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$LauncherSHA256
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (![Environment]::Is64BitProcess) { throw 'Use a 64-bit Windows PowerShell process.' }
$csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (!(Test-Path -LiteralPath $csc -PathType Leaf)) { throw 'The .NET Framework compiler is required.' }
$Original = (Get-Item -LiteralPath $Original -Force).FullName
$Target = (Get-Item -LiteralPath $Target -Force).FullName
$Output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if ($Target -eq $Original -or (Test-Path -LiteralPath $Output)) { throw 'Use distinct inputs and a new output directory.' }
foreach ($base in @($Original, $Target)) {
    if ($Output.StartsWith($base.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Keep all outputs outside the input folders.'
    }
}
if ($PSCmdlet.ParameterSetName -eq 'Verified') {
    foreach ($item in @(@('vodka.exe', $EngineSHA256), @('vodka-launcher.exe', $LauncherSHA256))) {
        $actual = (Get-FileHash -LiteralPath (Join-Path $Target $item[0]) -Algorithm SHA256).Hash
        if ($actual -ne $item[1]) { throw "Release hash mismatch for $($item[0])." }
    }
} elseif (!$Preview) {
    throw 'Choose a preview or provide both verified release hashes.'
}
$null = New-Item -ItemType Directory -Path $Output
$work = Join-Path $Output 'build'
$null = New-Item -ItemType Directory -Path $work
$pack = Join-Path $work 'Pack.exe'
$test = Join-Path $work 'Tests.exe'
$helper = Join-Path $work 'Update.exe'
$setup = Join-Path $work 'VODKA-0.9.2-to-0.9.3.exe'
$makensis = if ($env:MAKENSIS) { $env:MAKENSIS } else { (Get-Command makensis.exe -CommandType Application).Source }
$icon = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\..\launcher\src-tauri\icons\icon.ico')).FullName
$script = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\vodka-setup.nsi')).FullName
$options = @('/nologo', '/warnaserror', '/platform:x64', '/codepage:65001', '/optimize+')
$common = @('Delta.cs', 'Pair.cs', 'Engine.cs') | ForEach-Object { Join-Path $PSScriptRoot $_ }
$common += Join-Path $PSScriptRoot 'Helper.cs'
& $csc @options /define:PACKER "/out:$pack" $common[0] (Join-Path $PSScriptRoot 'Pack.cs')
if ($LASTEXITCODE) { throw 'Packer compilation failed.' }
& $pack $Original $Target $work $BuildId
if ($LASTEXITCODE) { throw 'Failed to reconstruct both files exactly.' }
$resources = @('pair.txt', 'vodka.exe.delta', 'vodka-launcher.exe.delta') | ForEach-Object {
    '/resource:' + (Join-Path $work $_) + ',' + $_
}
& $csc @options /target:winexe "/out:$helper" @resources @common
if ($LASTEXITCODE) { throw 'Update compilation failed.' }
& $csc @options /define:PATCH_TEST /main:VodkaPatch.Tests "/out:$test" @resources @common (Join-Path $PSScriptRoot 'Tests.cs')
if ($LASTEXITCODE) { throw 'Test compilation failed.' }
if ((Get-Item -LiteralPath $helper).VersionInfo.ProductVersion -ne '0.9.3') { throw 'Wrong helper version.' }
& $makensis /V2 /WX /DVERSION=0.9.3 "/DHELPER=$helper" "/DICON=$icon" "/DOUTFILE=$setup" $script
if ($LASTEXITCODE) { throw 'VODKA setup compilation failed.' }
& $test $Original $Target $setup
if ($LASTEXITCODE) { throw 'Update validation failed.' }
if ((Get-Item -LiteralPath $setup).VersionInfo.ProductVersion -ne '0.9.3') { throw 'Wrong updater version.' }
$leaf = if ($Preview) { 'PreviewOnly.exe' } else { 'VODKA-0.9.2-to-0.9.3.exe' }
$result = Join-Path $Output $leaf
[IO.File]::Copy($setup, $result, $false)
$sha = (Get-FileHash -LiteralPath $result -Algorithm SHA256).Hash
if ($sha -ne (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash) { throw 'Output integrity check failed.' }
[pscustomobject]@{ Asset=$leaf; Bytes=(Get-Item -LiteralPath $result).Length; SHA256=$sha; BuildId=$BuildId; Preview=[bool]$Preview }
