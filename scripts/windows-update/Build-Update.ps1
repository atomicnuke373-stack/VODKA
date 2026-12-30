# SPDX-License-Identifier: GPL-3.0-or-later
# Run on Windows x64, after building and verifying the matching engine and launcher.
[CmdletBinding(DefaultParameterSetName='Test')]
param(
    [Parameter(Mandatory)][string]$OriginalZip,
    [Parameter(Mandatory)][string]$TargetZip,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9a-f]{12}-[0-9]{14}\z')][string]$BuildId,
    [Parameter(Mandatory)][string]$Output,
    # The 0.9.6 wizard needs one real fixture for each additional starting
    # edition. The standard 0.9.3 pair still comes from the pinned source ZIP.
    [switch]$Universal,
    [string]$Source092,
    [string]$Source093Early,
    [string]$Source094,
    [string]$Source095,
    [Parameter(Mandatory, ParameterSetName='Test')][switch]$Preview,
    [Parameter(Mandatory, ParameterSetName='Verified')][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$TargetZipSHA256,
    [Parameter(Mandatory, ParameterSetName='Verified')][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$EngineSHA256,
    [Parameter(Mandatory, ParameterSetName='Verified')][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string]$LauncherSHA256
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (![Environment]::Is64BitProcess) { throw 'Use a 64-bit Windows PowerShell process.' }
$csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (!(Test-Path -LiteralPath $csc -PathType Leaf)) { throw 'The .NET Framework compiler is required.' }
$originalFile = Get-Item -LiteralPath $OriginalZip -Force
$targetFile = Get-Item -LiteralPath $TargetZip -Force
if ($originalFile -isnot [IO.FileInfo] -or $targetFile -isnot [IO.FileInfo] -or
    $originalFile.Extension -ne '.zip' -or $targetFile.Extension -ne '.zip' -or
    $originalFile.FullName -eq $targetFile.FullName) { throw 'Use two distinct Windows ZIP files.' }
$Output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $Output) { throw 'Use a new output directory.' }
if ($PSCmdlet.ParameterSetName -ne 'Verified' -and !$Preview) {
    throw 'Choose -Preview or provide the three verified release hashes.'
}
if ($env:VODKA_LOCAL_PREVIEW) { throw 'Use a clean release shell without VODKA_LOCAL_PREVIEW.' }
$version = if ($Universal) { '0.9.6' } else { '0.9.4' }
if ($Universal) {
    $fixtures = foreach ($folder in @($Source092, $Source093Early, $Source094, $Source095)) {
        if (!$folder) { throw 'Supply -Source092, -Source093Early, -Source094 and -Source095 for the universal wizard.' }
        $dir = Get-Item -LiteralPath $folder -Force
        if ($dir -isnot [IO.DirectoryInfo] -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Use an isolated source fixture folder for each version.'
        }
        $dir.FullName
    }
} elseif ($Source092 -or $Source093Early -or $Source094 -or $Source095) {
    throw 'Source fixture folders require -Universal.'
}
$null = New-Item -ItemType Directory -Path $Output
$work = Join-Path $Output 'build'
$null = New-Item -ItemType Directory -Path $work
$pack = Join-Path $work 'Pack.exe'
$test = Join-Path $work 'Tests.exe'
$helper = Join-Path $work 'Update.exe'
# The first 0.9.3 launcher checks this exact name. The same file serves
# manual updates from 0.9.2, both 0.9.3 editions, 0.9.4 and 0.9.5.
$leaf = if ($Preview) { 'PreviewOnly.exe' } else { "VODKA-0.9.3-to-$version.exe" }
$setup = Join-Path $work $leaf
$inputTest = Join-Path $work 'InputTests.exe'
$from = Join-Path $work 'source-0.9.3'
$to = Join-Path $work "target-$version"
$makensis = if ($env:MAKENSIS) { $env:MAKENSIS } else { (Get-Command makensis.exe -CommandType Application).Source }
$icon = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\..\launcher\src-tauri\icons\icon.ico')).FullName
$script = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..\vodka-setup.nsi')).FullName
$options = @('/nologo', '/warnaserror', '/platform:x64', '/codepage:65001', '/optimize+')
$pairFile = 'Pair.cs'
$testsFile = 'Tests.cs'
if ($Universal) {
    $options += '/define:UNIVERSAL'
    $pairFile = 'UniversalPair.cs'
    $testsFile = 'UniversalTests.cs'
}
$common = @('Delta.cs', $pairFile, 'Engine.cs', 'Source093.cs') | ForEach-Object { Join-Path $PSScriptRoot $_ }
$common += Join-Path $PSScriptRoot 'Helper.cs'
$builder = @($common[0], $common[3], (Join-Path $PSScriptRoot 'UpdateInputs.cs'))
& $csc @options /reference:System.IO.Compression.dll "/out:$inputTest" @builder (Join-Path $PSScriptRoot 'InputTests.cs')
if ($LASTEXITCODE) { throw 'Archive test compilation failed.' }
& $inputTest
if ($LASTEXITCODE) { throw 'Archive input checks failed.' }
& $csc @options /define:PACKER /reference:System.IO.Compression.dll "/out:$pack" @builder (Join-Path $PSScriptRoot 'Pack.cs')
if ($LASTEXITCODE) { throw 'Packer compilation failed.' }
$packArgs = @($originalFile.FullName, $targetFile.FullName, $work, $BuildId)
$defines = @("/DVERSION=$version")
if ($Universal) { $defines += '/DUNIVERSAL' }
if ($Preview) {
    $packArgs += 'preview'
    $defines += '/DPREVIEW_ONLY'
} else {
    $packArgs += @($TargetZipSHA256, $EngineSHA256, $LauncherSHA256)
}
& $pack @packArgs
if ($LASTEXITCODE) { throw 'ZIP verification or update preparation failed.' }
if ($Universal) {
    # Embed the staged pair once, directly. The existing solid LZMA stream
    # compresses both programs without any edition-specific payloads.
    $resources = @("/resource:$work\pair.txt,pair.txt", "/resource:$work\shaders.txt,shaders.txt",
                   "/resource:$to\vodka.exe,vodka.exe", "/resource:$to\vodka-launcher.exe,vodka-launcher.exe")
} else {
    $resources = @('pair.txt', 'vodka.exe.delta', 'launcher.payload') | ForEach-Object {
        '/resource:' + (Join-Path $work $_) + ',' + $_
    }
}
& $csc @options /target:winexe "/out:$helper" @resources @common
if ($LASTEXITCODE) { throw 'Update compilation failed.' }
& $csc @options /define:PATCH_TEST /main:VodkaPatch.Tests "/out:$test" @resources @common (Join-Path $PSScriptRoot $testsFile)
if ($LASTEXITCODE) { throw 'Test compilation failed.' }
if ((Get-Item -LiteralPath $helper).VersionInfo.ProductVersion -ne $version) { throw 'Wrong helper version.' }
& $makensis /V2 /WX @defines "/DHELPER=$helper" "/DICON=$icon" "/DOUTFILE=$setup" $script
if ($LASTEXITCODE) { throw 'VODKA setup compilation failed.' }
# The early launcher rejects 32-bit helpers before it offers Open updater.
$binary = [IO.File]::ReadAllBytes($setup)
$pe = [BitConverter]::ToInt32($binary, 60)
if ($pe -lt 64 -or $pe -gt $binary.Length - 6 -or
    [BitConverter]::ToUInt16($binary, 0) -ne 0x5a4d -or
    [BitConverter]::ToUInt32($binary, $pe) -ne 0x4550 -or
    [BitConverter]::ToUInt16($binary, $pe+4) -ne 0x8664) {
    throw 'The VODKA 0.9.3 updater requires an x64 Windows executable.'
}
if ($binary.Length -lt 1024 -or $binary.Length -gt 128MB) { throw 'Unsupported legacy launcher update size.' }
if (!$Universal -and $binary.Length -ge $targetFile.Length) {
    throw 'The wizard is no smaller than the full Windows ZIP. Review the deltas.'
}
$testArgs = @($from, $to, $setup)
if ($Universal) { $testArgs += $fixtures }
& $test @testArgs
if ($LASTEXITCODE) { throw 'Update validation failed.' }
if ((Get-Item -LiteralPath $setup).VersionInfo.ProductVersion -ne $version) { throw 'Wrong updater version.' }
$result = Join-Path $Output $leaf
[IO.File]::Copy($setup, $result, $false)
$sha = (Get-FileHash -LiteralPath $result -Algorithm SHA256).Hash
if ($sha -ne (Get-FileHash -LiteralPath $setup -Algorithm SHA256).Hash) { throw 'Output integrity check failed.' }
[pscustomobject]@{ Asset=$leaf; Bytes=(Get-Item -LiteralPath $result).Length; SHA256=$sha; BuildId=$BuildId; Preview=[bool]$Preview }
