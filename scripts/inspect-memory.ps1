#requires -Version 5.1
<#
.SYNOPSIS
Read one Windows memory snapshot and the last system exhaustion event.
.DESCRIPTION
No tracing session is started. No services, files or system settings are
changed. Pool labels describe allocations, not the process responsible.
Run with -Json to save a machine-readable snapshot by redirecting stdout.
.PARAMETER IncludeApps
Show the eight largest groups by private working set. This can reveal the
names of running processes. Without this switch only totals are reported.
#>
[CmdletBinding()]
param([switch]$Json, [switch]$IncludeApps)

$ErrorActionPreference = 'Stop'

function ConvertTo-GiB([double]$Bytes) {
    [Math]::Round($Bytes / 1GB, 3)
}

function Get-ProcessUsage {
    # Never add shared pages once per process. Omit the aggregate counter,
    # which already includes the instances, and Windows' idle placeholder.
    $rows = @(Get-CimInstance -ClassName Win32_PerfFormattedData_PerfProc_Process -Property Name,IDProcess,PrivateBytes,WorkingSetPrivate |
        Where-Object { $_.IDProcess -gt 0 -and $_.Name -ne '_Total' })
    if (-not $rows.Count -or $null -eq $rows[0].WorkingSetPrivate) {
        throw 'Private working sets are unavailable.'
    }
    $apps = @()
    if ($IncludeApps) {
        $apps = @($rows | Group-Object { $_.Name -replace '#\d+$','' } | ForEach-Object {
            [pscustomobject]@{
                Image = $_.Name
                Instances = $_.Count
                PrivateRamMiB = [Math]::Round(($_.Group | Measure-Object -Property WorkingSetPrivate -Sum).Sum / 1MB, 1)
                PrivateCommitMiB = [Math]::Round(($_.Group | Measure-Object -Property PrivateBytes -Sum).Sum / 1MB, 1)
            }
        } | Sort-Object PrivateRamMiB -Descending | Select-Object -First 8)
    }
    [pscustomobject]@{
        Count = $rows.Count
        PrivateRamGiB = ConvertTo-GiB (($rows | Measure-Object -Property WorkingSetPrivate -Sum).Sum)
        PrivateCommitGiB = ConvertTo-GiB (($rows | Measure-Object -Property PrivateBytes -Sum).Sum)
        Apps = $apps
    }
}

function Get-CurrentPoolTags {
    # Optional on restricted systems. SystemPoolTagInformation returns counts
    # and bytes by tag, with 64-bit fields aligned on native Win64.
    if (-not [Environment]::Is64BitProcess) { throw 'Use a 64-bit PowerShell process for live pool tags.' }
    if (-not ('Vodka.MemorySnapshot' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
namespace Vodka {
    public class PoolUsage {
        public string Tag;
        public long PagedBytes, NonpagedBytes, PagedOutstanding, NonpagedOutstanding;
    }
    public static class MemorySnapshot {
        [DllImport("ntdll.dll")]
        static extern int NtQuerySystemInformation(int kind, IntPtr result, int capacity, out int used);

        public static PoolUsage[] ReadTags() {
            int size = 512 * 1024;
            for (int attempt = 0; attempt < 4 && size <= 16 * 1024 * 1024; attempt++) {
                IntPtr buf = Marshal.AllocHGlobal(size);
                try {
                    int used;
                    int status = NtQuerySystemInformation(22, buf, size, out used);
                    if (status == unchecked((int)0xc0000004)) {
                        size = Math.Max(size * 2, checked(used + 4096));
                        continue;
                    }
                    if (status != 0) throw new InvalidOperationException("Pool counters unavailable (0x" + status.ToString("X8") + ")");
                    if (used < 8 || used > size) throw new InvalidOperationException("Pool counters have an unknown size.");
                    int count = Marshal.ReadInt32(buf);
                    if (count < 0 || count > (used - 8) / 40) throw new InvalidOperationException("Pool tag layout was not recognized.");
                    var result = new List<PoolUsage>();
                    for (int i = 0; i < count; ++i) {
                        int offset = 8 + i * 40;
                        var p = new PoolUsage();
                        p.Tag = Marshal.PtrToStringAnsi(IntPtr.Add(buf, offset), 4).TrimEnd('\0');
                        p.PagedBytes = Marshal.ReadInt64(buf, offset + 16);
                        p.NonpagedBytes = Marshal.ReadInt64(buf, offset + 32);
                        p.PagedOutstanding = unchecked((uint)(Marshal.ReadInt32(buf, offset + 4) - Marshal.ReadInt32(buf, offset + 8)));
                        p.NonpagedOutstanding = unchecked((uint)(Marshal.ReadInt32(buf, offset + 24) - Marshal.ReadInt32(buf, offset + 28)));
                        if (p.PagedBytes != 0 || p.NonpagedBytes != 0) result.Add(p);
                    }
                    return result.ToArray();
                } finally {
                    Marshal.FreeHGlobal(buf);
                }
            }
            throw new InvalidOperationException("Pool counters exceeded the bounded snapshot buffer.");
        }
    }
}
'@
    }
    [Vodka.MemorySnapshot]::ReadTags()
}

function Get-LastExhaustion {
    $filter = @{ LogName='System'; ProviderName='Microsoft-Windows-Resource-Exhaustion-Detector'; Id=2004 }
    $event = Get-WinEvent -FilterHashtable $filter -MaxEvents 1 -ErrorAction SilentlyContinue
    if (-not $event) { return }
    [xml]$doc = $event.ToXml()
    $d = $doc.Event.UserData.MemoryExhaustionInfo
    if (-not $d.SystemInfo) { return }
    [pscustomobject]@{
        TimeLocal = $event.TimeCreated.ToString('yyyy-MM-dd HH:mm:ss')
        CommitGiB = ConvertTo-GiB $d.SystemInfo.SystemCommitCharge
        LimitGiB = ConvertTo-GiB $d.SystemInfo.SystemCommitLimit
        ProcessCommitGiB = ConvertTo-GiB $d.SystemInfo.ProcessCommitCharge
        TopPagedTag = $d.PagedPoolInfo.Tag_1.Name
        TopPagedGiB = ConvertTo-GiB $d.PagedPoolInfo.Tag_1.PoolUsed
        TopNonpagedTag = $d.NonPagedPoolInfo.Tag_1.Name
        TopNonpagedGiB = ConvertTo-GiB $d.NonPagedPoolInfo.Tag_1.PoolUsed
    }
}

$os = Get-CimInstance -ClassName Win32_OperatingSystem
$mem = Get-CimInstance -ClassName Win32_PerfFormattedData_PerfOS_Memory
$processes = $null
$processError = $null
try { $processes = Get-ProcessUsage } catch { $processError = $_.Exception.Message }
$tagError = $null
$tags = @()
try { $tags = @(Get-CurrentPoolTags) } catch { $tagError = $_.Exception.Message }
$top = @($tags | Sort-Object { $_.PagedBytes + $_.NonpagedBytes } -Descending | Select-Object -First 6)
$etw = @($tags | Where-Object { $_.Tag -cin @('EtwD','Etwr') })
$drives = @(Get-CimInstance -ClassName Win32_LogicalDisk -Filter 'DriveType = 3' |
    Sort-Object DeviceID | ForEach-Object {
        [pscustomobject]@{
            Drive = $_.DeviceID
            TotalGB = [Math]::Round($_.Size / 1e9, 2)
            UsedGB = [Math]::Round(($_.Size - $_.FreeSpace) / 1e9, 2)
            FreeGB = [Math]::Round($_.FreeSpace / 1e9, 2)
            FreeGiB = ConvertTo-GiB $_.FreeSpace
            PercentFree = if ($_.Size) { [Math]::Round(100 * $_.FreeSpace / $_.Size, 1) }
        }
    })
$pages = @(Get-CimInstance -ClassName Win32_PageFileUsage)
$snapshot = [pscustomobject]@{
    TimeLocal = (Get-Date).ToString('yyyy-MM-dd HH:mm:ss')
    BootLocal = $os.LastBootUpTime.ToString('yyyy-MM-dd HH:mm:ss')
    UsableRAMGiB = ConvertTo-GiB ($os.TotalVisibleMemorySize * 1KB)
    AvailableGiB = ConvertTo-GiB $mem.AvailableBytes
    ProcessCount = $processes.Count
    ProcessPrivateRamGiB = $processes.PrivateRamGiB
    ResidentSystemCacheGiB = ConvertTo-GiB $mem.SystemCacheResidentBytes
    ProcessPrivateCommitGiB = $processes.PrivateCommitGiB
    ProcessError = $processError
    LargestApps = $processes.Apps
    CommitGiB = ConvertTo-GiB $mem.CommittedBytes
    CommitLimitGiB = ConvertTo-GiB $mem.CommitLimit
    CommitFreeGiB = ConvertTo-GiB ([double]$mem.CommitLimit - [double]$mem.CommittedBytes)
    PageFilesAllocatedMiB = [int64]($pages | Measure-Object -Property AllocatedBaseSize -Sum).Sum
    PageFilesInUseMiB = [int64]($pages | Measure-Object -Property CurrentUsage -Sum).Sum
    PagedPoolGiB = ConvertTo-GiB $mem.PoolPagedBytes
    ResidentPagedPoolGiB = ConvertTo-GiB $mem.PoolPagedResidentBytes
    NonpagedPoolGiB = ConvertTo-GiB $mem.PoolNonpagedBytes
    PoolTagError = $tagError
    LargestTags = $top
    EventTracing = $etw
    LastExhaustion = Get-LastExhaustion
    Drives = $drives
}
if ($Json) { $snapshot | ConvertTo-Json -Depth 5; return }
'Windows memory now'
$snapshot | Select-Object -ExcludeProperty LargestTags,EventTracing,LastExhaustion,PoolTagError,Drives,ProcessError,LargestApps | Format-List
'Private RAM excludes shared memory, the system cache and kernel allocations.'
'These counters are sampled separately and can overlap. They do not form a complete breakdown.'
'Commit includes memory backed by RAM or the page file. Pool totals overlap commit.'
'Resident paged pool and nonpaged pool use physical RAM. Avoid adding the figures together.'
'Disk space is separate. GB uses decimal units. File Explorer shows binary GiB as GB.'
$drives | Format-Table -AutoSize
if ($processError) { Write-Warning $processError }
if ($snapshot.LargestApps) {
    'Largest private working sets, grouped by process name'
    $snapshot.LargestApps | Format-Table -AutoSize
}
if ($tagError) { Write-Warning $tagError }
if ($top) {
    'Largest kernel tags, with Event Tracing entries included for comparison'
    @($top + @($etw | Where-Object { $_ -notin $top })) |
        Select-Object Tag, @{n='PagedMiB'; e={[Math]::Round($_.PagedBytes / 1MB, 2)}},
            @{n='NonpagedMiB'; e={[Math]::Round($_.NonpagedBytes / 1MB, 2)}},
            PagedOutstanding, NonpagedOutstanding | Format-Table -AutoSize
    'EtwD is Event Tracing data and Etwr is its reply queue. Tags alone cannot identify the requester.'
    if (-not $etw) { 'Neither of those tags has outstanding bytes in this snapshot.' }
}
if ($snapshot.LastExhaustion) {
    'Most recent resource exhaustion event 2004 (historical)'
    $snapshot.LastExhaustion | Format-List
}
