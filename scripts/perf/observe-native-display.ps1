[CmdletBinding()]
param(
    [Parameter(Mandatory)][int]$TestProcessId,
    [Parameter(Mandatory)][long]$WindowHandle,
    [Parameter(Mandatory)][string]$RunDirectory,
    [ValidateRange(1,240)][int]$MaximumSeconds = 150
)
$ErrorActionPreference='Stop'
if (!('Tty7PerfMonitorV2' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'monitor.cs') }
$perfRun=[IO.Path]::GetFullPath($RunDirectory)
$perfSamplesPath=Join-Path $perfRun 'native-monitor-samples.jsonl'
$perfMetadataPath=Join-Path $perfRun 'native-monitor-metadata.json'
if ((Test-Path $perfSamplesPath) -or (Test-Path $perfMetadataPath)) { throw 'Observer artifacts must be new.' }
$perfProcess=Get-Process -Id $TestProcessId
$perfExecutable=$perfProcess.Path
$perfMetadata=[ordered]@{
    schema_version=1; source='isolated physical HWND monitor observations; native DXGI bridge diagnostic'
    test_pid=$TestProcessId; hwnd=$WindowHandle; qpc_frequency=[Diagnostics.Stopwatch]::Frequency
    target_monitor=$null; target_monitor_after=$null; monitor_transition_detected=$false
    monitor_read_error=$null; target_window_retired_qpc=$null
    executable=$perfExecutable; executable_sha256=(Get-FileHash -LiteralPath $perfExecutable).Hash.ToLowerInvariant()
    started_qpc=[Diagnostics.Stopwatch]::GetTimestamp(); finished_qpc=$null
    sampling_interval_ms=250; acceptance=$false
}
try {
    $perfMetadata.cpu=@(Get-CimInstance Win32_Processor|Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
    $perfMetadata.video_controllers=@(Get-CimInstance Win32_VideoController|Select-Object Name,DriverVersion,CurrentRefreshRate)
} catch { $perfMetadata.hardware_query_error=$_.Exception.Message }
$perfWriter=[IO.StreamWriter]::new([IO.File]::Open($perfSamplesPath,[IO.FileMode]::CreateNew))
$perfDeadline=[DateTime]::UtcNow.AddSeconds($MaximumSeconds)
try {
    while ([DateTime]::UtcNow -lt $perfDeadline) {
        try {
            $perfMonitor=[Tty7PerfMonitorV2]::Read($WindowHandle,[uint32]$TestProcessId)
            $perfQpc=[Diagnostics.Stopwatch]::GetTimestamp()
            $perfWriter.WriteLine(([ordered]@{qpc=$perfQpc;monitor=$perfMonitor}|ConvertTo-Json -Depth 8 -Compress))
            $perfWriter.Flush()
            if (!$perfMetadata.target_monitor) { $perfMetadata.target_monitor=$perfMonitor }
            foreach($perfField in @('Device','RefreshNumerator','RefreshDenominator','Dpi')) {
                if ($perfMonitor.$perfField -ne $perfMetadata.target_monitor.$perfField) { $perfMetadata.monitor_transition_detected=$true }
            }
            $perfMetadata.target_monitor_after=$perfMonitor
            $perfMetadata.last_monitor_qpc=$perfQpc
        } catch {
            $perfMetadata.target_window_retired_qpc=[Diagnostics.Stopwatch]::GetTimestamp()
            $perfMetadata.monitor_read_error=$_.Exception.Message
            break
        }
        Start-Sleep -Milliseconds 250
    }
    if ([DateTime]::UtcNow -ge $perfDeadline) { $perfMetadata.observer_timeout=$true }
} finally {
    $perfWriter.Dispose()
    $perfMetadata.finished_qpc=[Diagnostics.Stopwatch]::GetTimestamp()
    $perfSummaryPath=Join-Path $perfRun 'probe-summary.json'
    if (Test-Path -LiteralPath $perfSummaryPath) {
        $perfSummary=Get-Content -LiteralPath $perfSummaryPath -Raw|ConvertFrom-Json
        $perfEnd=$perfSummary.measurement.end_qpc
        # Expected probe retirement after completed measurement is preserved,
        # while a pre-end read failure still invalidates the physical interval.
        if ($perfEnd -and $perfMetadata.last_monitor_qpc -ge $perfEnd -and $perfMetadata.target_window_retired_qpc -gt $perfEnd) {
            $perfMetadata.post_measurement_retirement=[ordered]@{qpc=$perfMetadata.target_window_retired_qpc;error=$perfMetadata.monitor_read_error}
            $perfMetadata.target_window_retired_qpc=$null
            $perfMetadata.monitor_read_error=$null
        }
        $perfMetadata.probe_summary_sha256=(Get-FileHash -LiteralPath $perfSummaryPath).Hash.ToLowerInvariant()
    }
    $perfMetadata|ConvertTo-Json -Depth 10|Set-Content -LiteralPath $perfMetadataPath -Encoding utf8
}
