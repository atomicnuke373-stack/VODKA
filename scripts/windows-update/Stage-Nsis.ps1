# SPDX-License-Identifier: GPL-3.0-or-later
# Produce a private NSIS 3.13 tree with both Windows targets. Neither input
# is installed system-wide. Both archives are pinned before extraction.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Directory)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
Set-StrictMode -Version Latest
$root = (New-Item -Path $Directory -ItemType Directory).FullName

function Get-CheckedTool([string[]]$Mirrors, [string]$Name, [string]$Digest) {
    $file = Join-Path $root $Name
    foreach ($address in $Mirrors) {
        try {
            Invoke-WebRequest -UseBasicParsing -Uri $address -OutFile $file -TimeoutSec 60 -UserAgent 'VODKA-Release/0.9.4'
            if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ceq $Digest) { return $file }
        } catch {
            Write-Host "The mirror for $Name was unavailable."
        }
    }
    throw "Could not verify the pinned $Name download."
}
function Expand-Tool([string[]]$Arguments) {
    & tar.exe @Arguments
    if ($LASTEXITCODE -ne 0) { throw 'Failed to unpack the verified NSIS toolchain.' }
}

$win = Get-CheckedTool @(
    'https://downloads.sourceforge.net/project/nsis/NSIS%203/3.13/nsis-3.13.zip?download=1',
    'https://downloads.sourceforge.net/project/nsis/NSIS%203/3.13/nsis-3.13.zip'
) 'nsis-3.13.zip' 'BA63DFFC4410EE89193E1CB5A41989991BD77C61068DA17E3156D136B7B0B3D8'
# https://packages.debian.org/sid/all/nsis-common/download
$x64 = Get-CheckedTool @(
    'https://deb.debian.org/debian/pool/main/n/nsis/nsis-common_3.13-1_all.deb',
    'https://ftp.debian.org/debian/pool/main/n/nsis/nsis-common_3.13-1_all.deb'
) 'nsis-common_3.13-1_all.deb' '5D66CF54A09214DD7874A038A94AF42894066D1FB136D662619528B0C7ED1C8C'
$tool = Join-Path $root 'nsis-3.13'
Expand-Tool @('-xf', $win, '-C', $root)
Expand-Tool @('-xf', $x64, '-C', $root, 'data.tar.xz')
Expand-Tool @('-xf', (Join-Path $root 'data.tar.xz'), '-C', $tool, '--strip-components', '4',
    './usr/share/nsis/Plugins/amd64-unicode', './usr/share/nsis/Stubs/*-amd64-unicode')
foreach ($file in @('makensis.exe', 'Stubs\lzma_solid-amd64-unicode', 'Plugins\amd64-unicode\System.dll',
                    'Plugins\amd64-unicode\nsDialogs.dll')) {
    if (!(Test-Path -LiteralPath (Join-Path $tool $file) -PathType Leaf)) { throw "Missing NSIS tool $file" }
}
$compiler = Join-Path $tool 'makensis.exe'
if ((& $compiler /VERSION) -cne 'v3.13' -or $LASTEXITCODE -ne 0) { throw 'Unexpected NSIS compiler.' }
return $compiler
