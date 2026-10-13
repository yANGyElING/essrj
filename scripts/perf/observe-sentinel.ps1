[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateRange(1,2147483647)][int]$TestProcessId,
    [Parameter(Mandatory)][long]$WindowHandle,
    [Parameter(Mandatory)][string]$OutputFile,
    [Parameter(Mandatory)][double]$OriginX,
    [Parameter(Mandatory)][double]$OriginY,
    [Parameter(Mandatory)][double]$ScaleFactor,
    [ValidateRange(1,86400)][int]$Seconds = 60,
    [ValidateRange(1,1000)][int]$IntervalMilliseconds = 8
)
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.Major -lt 7 -or !$IsWindows) { throw 'Windows PowerShell 7 required.' }
if (!('Tty7PerfMonitorV2' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'monitor.cs') }
if (!('Tty7PerfSentinel' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'sentinel.cs') }
$perfTarget = [Tty7PerfMonitorV2]::Read($WindowHandle, [uint32]$TestProcessId)
$perfFullOutput = [IO.Path]::GetFullPath($OutputFile)
$perfStream = [IO.File]::Open($perfFullOutput, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::Read)
$perfWriter = [IO.StreamWriter]::new($perfStream, [Text.UTF8Encoding]::new($false))
$perfWriter.AutoFlush = $true
$perfStartQpc = [Diagnostics.Stopwatch]::GetTimestamp()
$perfDeadlineQpc = $perfStartQpc + [Diagnostics.Stopwatch]::Frequency * $Seconds
try {
    $perfWriter.WriteLine(([ordered]@{
        event = 'sentinel_metadata'; schema = 1; pid = $TestProcessId; hwnd = $WindowHandle
        qpc_frequency = [Diagnostics.Stopwatch]::Frequency; started_qpc = $perfStartQpc
        evidence_source = 'printwindow_offscreen_surface'; proves_visible_display = $false
        target_monitor = $perfTarget; origin_x_logical = $OriginX; origin_y_logical = $OriginY; scale_factor = $ScaleFactor
        limitations = @('PrintWindow can invoke a new paint or return stale/blank redirected content.',
            'QPC brackets the surface read, not display or scanout.',
            'Only decoded sentinel cells are retained; no screenshot or desktop content is acquired.',
            'Native scene origin must be validated as client coordinates. Revision wraps every 2^24 frames.',
            'Never join nearest ETW times as an exact frame identity. This diagnostic cannot pass acceptance.')
    } | ConvertTo-Json -Depth 8 -Compress))
    while ([Diagnostics.Stopwatch]::GetTimestamp() -lt $perfDeadlineQpc) {
        $perfSample = [Tty7PerfSentinel]::Read($WindowHandle, [uint32]$TestProcessId, $OriginX, $OriginY, $ScaleFactor)
        $perfWriter.WriteLine((@{ event = 'sentinel_sample'; sample = $perfSample } | ConvertTo-Json -Depth 8 -Compress))
        Start-Sleep -Milliseconds $IntervalMilliseconds
    }
} catch {
    $perfWriter.WriteLine((@{ event = 'sentinel_error'; error = $_.Exception.Message; qpc = [Diagnostics.Stopwatch]::GetTimestamp() } | ConvertTo-Json -Compress))
    throw
} finally {
    $perfWriter.Dispose()
}
Write-Output "Offscreen sentinel diagnostics: $perfFullOutput (cannot prove visible display)."
