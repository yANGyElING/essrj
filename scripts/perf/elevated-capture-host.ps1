[CmdletBinding()]
param([Parameter(Mandatory)][string]$RunDirectory)
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.Major -lt 7 -or !$IsWindows) { throw 'Windows PowerShell 7 required.' }
$perfPrincipal = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (!$perfPrincipal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'This explicit capture host needs the approved elevation.' }
$perfRoot = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$perfAllowed = [IO.Path]::GetFullPath((Join-Path $perfRoot 'target/tmp/perf-tools/elevated-'))
$perfRun = [IO.Path]::GetFullPath($RunDirectory)
if (!$perfRun.StartsWith($perfAllowed, [StringComparison]::OrdinalIgnoreCase)) { throw 'Capture host directory must be target/tmp/perf-tools/elevated-*.' }
if (!(Test-Path -LiteralPath $perfRun -PathType Container)) { throw 'Prepare the explicit request directory before elevation.' }
$perfScripts = @('capture-presentmon.ps1','probe-presentmon.ps1','get-presentmon.ps1','monitor.cs','sentinel.cs','observe-sentinel.ps1')
$perfPins = Get-Content -LiteralPath (Join-Path $perfRun 'approved-scripts.json') -Raw | ConvertFrom-Json -AsHashtable
function Assert-CaptureScripts {
    foreach ($perfScript in $perfScripts) {
        $perfDigest = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot $perfScript) -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($perfPins[$perfScript] -ne $perfDigest) { throw "Capture script changed after elevation approval: $perfScript" }
    }
}
Assert-CaptureScripts
[ordered]@{ pid=$PID; elevated=$true; scope='isolated HWND/PID capture only'; started_utc=[DateTime]::UtcNow.ToString('o') } |
    ConvertTo-Json | Set-Content -LiteralPath (Join-Path $perfRun 'host-started.json') -Encoding utf8
$perfSeen = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$perfDeadline = [DateTime]::UtcNow.AddHours(24)
try {
    while ([DateTime]::UtcNow -lt $perfDeadline -and !(Test-Path -LiteralPath (Join-Path $perfRun 'stop'))) {
        foreach ($perfRequest in Get-ChildItem -LiteralPath $perfRun -Filter 'request-*.json' -File | Where-Object Name -Match '^request-[0-9]+\.json$' | Sort-Object Name) {
            if (!$perfSeen.Add($perfRequest.Name)) { continue }
            $perfResult = [ordered]@{ request=$perfRequest.Name; started_utc=[DateTime]::UtcNow.ToString('o'); success=$false; error=$null }
            try {
                Assert-CaptureScripts
                $perfTask = Get-Content -LiteralPath $perfRequest.FullName -Raw | ConvertFrom-Json -AsHashtable
                if ($perfTask.kind -eq 'permission-probe') {
                    & (Join-Path $PSScriptRoot 'probe-presentmon.ps1') *> (Join-Path $perfRun ($perfRequest.BaseName + '.log'))
                    if (!$?) { throw 'Collector permission probe failed; inspect its preserved artifacts.' }
                } elseif ($perfTask.kind -eq 'capture') {
                    $perfOut = [IO.Path]::GetFullPath([string]$perfTask.output_directory)
                    $perfPrefix = [IO.Path]::GetFullPath((Join-Path $perfRoot 'target/tmp/perf-results')) + [IO.Path]::DirectorySeparatorChar
                    if (!$perfOut.StartsWith($perfPrefix, [StringComparison]::OrdinalIgnoreCase)) { throw 'Capture output must be under target/tmp/perf-results.' }
                    $perfCaptureArgs = @{ TestProcessId=[int]$perfTask.test_pid; WindowHandle=[long]$perfTask.hwnd; OutputDirectory=$perfOut; Tag=[string]$perfTask.tag; Seconds=[int]$perfTask.seconds; Scenario=[string]$perfTask.scenario }
                    if ($perfTask.smoke) { $perfCaptureArgs.Smoke=$true }
                    & (Join-Path $PSScriptRoot 'capture-presentmon.ps1') @perfCaptureArgs *> (Join-Path $perfRun ($perfRequest.BaseName + '.log'))
                    if (!$?) { throw 'Owned collector failed; inspect capture metadata.' }
                } else { throw 'Only permission-probe and explicit isolated capture requests are accepted.' }
                $perfResult.success=$true
            } catch { $perfResult.error=$_.Exception.Message }
            $perfResult.finished_utc=[DateTime]::UtcNow.ToString('o')
            $perfResult | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $perfRun ($perfRequest.BaseName + '.result.json')) -Encoding utf8
        }
        Start-Sleep -Milliseconds 250
    }
} finally {
    [ordered]@{ pid=$PID; finished_utc=[DateTime]::UtcNow.ToString('o') } | ConvertTo-Json |
        Set-Content -LiteralPath (Join-Path $perfRun 'host-stopped.json') -Encoding utf8
}
