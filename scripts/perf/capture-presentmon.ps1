[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateRange(1,2147483647)][int]$TestProcessId,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [Parameter(Mandatory)][ValidateSet('baseline','final')][string]$Tag,
    [ValidateRange(1,86400)][int]$Seconds = 60,
    [switch]$Smoke,
    [long]$WindowHandle = 0,
    [string]$Scenario = 'unspecified',
    [string]$RevisionSidecar,
    [string]$ProbeSidecar,
    [string]$ProbeSummary,
    [string]$SentinelEvidenceFile,
    [string]$PresentMonPath
)
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.Major -lt 7) { throw 'Run with PowerShell 7 (pwsh).' }
if (!$IsWindows) { throw 'PresentMon capture requires Windows.' }
if (!$Smoke -and $Seconds -lt 60) { throw 'Acceptance captures require at least 60 seconds; use -Smoke for diagnostics.' }
if ($Scenario -eq 'unspecified' -and !$Smoke) { throw 'Provide an acceptance scenario name.' }
$perfRoot = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
if (!$PresentMonPath) { $PresentMonPath = Join-Path $perfRoot 'target/tmp/perf-tools/PresentMon-2.6.0-x64.exe' }
$perfPath = (Resolve-Path $PresentMonPath).Path
$perfExpectedHash = 'b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af'
if ((Get-FileHash $perfPath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $perfExpectedHash) {
    throw 'Only the pinned official PresentMon 2.6.0 executable is accepted.'
}
$perfTest = Get-Process -Id $TestProcessId
if (!$WindowHandle) { $WindowHandle = $perfTest.MainWindowHandle.ToInt64() }
$perfMonitor = $null
if ($WindowHandle) {
    if (!('Tty7PerfMonitorV2' -as [type])) { Add-Type -Path (Join-Path $PSScriptRoot 'monitor.cs') }
    $perfMonitor = [Tty7PerfMonitorV2]::Read($WindowHandle, [uint32]$TestProcessId)
} else { throw 'Every capture requires an explicit isolated test window HWND (or a discoverable MainWindowHandle).' }
$perfOutput = [IO.Path]::GetFullPath($OutputDirectory)
if (Test-Path $perfOutput) {
    if (@(Get-ChildItem $perfOutput -Force).Count) { throw 'Use a new or empty output directory; capture evidence is never overwritten.' }
} else { New-Item -ItemType Directory -Path $perfOutput -Force | Out-Null }
$perfSession = 'tty7-perf-' + [guid]::NewGuid().ToString('N')
$perfCsv = Join-Path $perfOutput 'presentmon.csv'
$perfArguments = @('--process_id',"$TestProcessId",'--output_file',$perfCsv,
    '--qpc_time','--v2_metrics','--write_display_metadata','--track_frame_type','--track_app_timing','--write_frame_id','--timed',"$Seconds",
    '--terminate_after_timed','--terminate_on_proc_exit','--session_name',$perfSession,'--no_console_stats')
$perfMetadata = [ordered]@{
    schema_version = 2; tag = $Tag; smoke = [bool]$Smoke; requested_seconds = $Seconds
    presentmon_executable = $perfPath; output_directory = $perfOutput
    scenario = $Scenario; test_pid = $TestProcessId; test_process = $perfTest.ProcessName
    test_process_started_utc = $perfTest.StartTime.ToUniversalTime().ToString('o')
    hwnd = $WindowHandle; target_monitor = $perfMonitor
    monitor_note = 'NativeRefreshHz is the QueryDisplayConfig active target rational for this HWND monitor; NativeRefreshHzInteger is the EnumDisplaySettings cross-check. VRR needs separate cadence evidence. Do not move the window across monitors during capture.'
    qpc_frequency = [Diagnostics.Stopwatch]::Frequency
    user_interactive = [Environment]::UserInteractive
    presentmon_version = '2.6.0'; presentmon_sha256 = $perfExpectedHash; presentmon_arguments = $perfArguments
    presentmon_download_url = 'https://github.com/GameTechDev/PresentMon/releases/download/v2.6.0/PresentMon-2.6.0-x64.exe'
    presentmon_hash_provenance = 'Locally pinned SHA256 measured from the official release download; publisher checksum not independently verified.'
    session_name = $perfSession; started_utc = [DateTime]::UtcNow.ToString('o')
    started_qpc = [Diagnostics.Stopwatch]::GetTimestamp()
    elevated = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
    status = 'starting'; collector_exit_code = $null; error = $null
    git_head = (& git -C $perfRoot rev-parse HEAD 2>$null | Out-String).Trim()
    git_dirty = [bool](& git -C $perfRoot status --porcelain 2>$null)
}
try {
    $perfMetadata.cpu = @(Get-CimInstance Win32_Processor | Select-Object Name,NumberOfCores,NumberOfLogicalProcessors)
    $perfMetadata.video_controllers = @(Get-CimInstance Win32_VideoController | Select-Object Name,CurrentRefreshRate,DriverVersion)
} catch { $perfMetadata.hardware_query_error = $_.Exception.Message }
$perfMetadataPath = Join-Path $perfOutput 'metadata.json'
$perfMetadata | ConvertTo-Json -Depth 8 | Set-Content $perfMetadataPath -Encoding utf8
try {
    if ($perfTest.HasExited) { throw 'Test process exited before capture started.' }
    $perfStart = [Diagnostics.ProcessStartInfo]::new($perfPath)
    $perfStart.UseShellExecute = $false
    $perfStart.CreateNoWindow = $true
    $perfStart.RedirectStandardOutput = $true
    $perfStart.RedirectStandardError = $true
    foreach ($perfArgument in $perfArguments) { $perfStart.ArgumentList.Add($perfArgument) }
    $perfCapture = [Diagnostics.Process]::Start($perfStart)
    $perfStdout = $perfCapture.StandardOutput.ReadToEndAsync()
    $perfStderr = $perfCapture.StandardError.ReadToEndAsync()
    $perfMonitorSamples = [Collections.Generic.List[object]]::new()
    $perfMonitorSamples.Add([ordered]@{qpc=[Diagnostics.Stopwatch]::GetTimestamp();monitor=$perfMonitor})
    $perfMetadata.target_monitor_samples = $perfMonitorSamples
    $perfMetadata.target_window_retired_qpc = $null
    $perfMetadata.monitor_read_error = $null
    $perfMetadata.monitor_transition_detected = $false
    $perfDeadline = [DateTime]::UtcNow.AddSeconds($Seconds + 20)
    while (!$perfCapture.WaitForExit(1000) -and [DateTime]::UtcNow -lt $perfDeadline) {
        if ($perfMetadata.target_window_retired_qpc) { continue }
        try {
            $perfObserved = [Tty7PerfMonitorV2]::Read($WindowHandle, [uint32]$TestProcessId)
            $perfMonitorSamples.Add([ordered]@{qpc=[Diagnostics.Stopwatch]::GetTimestamp();monitor=$perfObserved})
            if ($perfObserved.Device -ne $perfMonitor.Device -or
                $perfObserved.NativeRefreshHz -ne $perfMonitor.NativeRefreshHz -or
                $perfObserved.Dpi -ne $perfMonitor.Dpi) { $perfMetadata.monitor_transition_detected = $true }
        } catch {
            $perfMetadata.monitor_read_error = $_.Exception.Message
            $perfMetadata.target_window_retired_qpc = [Diagnostics.Stopwatch]::GetTimestamp()
        }
    }
    # Only this freshly created collector can be terminated. A retired target
    # is preserved as an observation, never queried as though still alive.
    if (!$perfCapture.HasExited) {
        $perfCapture.Kill()
        $perfCapture.WaitForExit()
        $perfMetadata.status = 'collector_timeout'
    }
    $perfStdout.Result | Set-Content (Join-Path $perfOutput 'presentmon.stdout.log') -Encoding utf8
    $perfStderr.Result | Set-Content (Join-Path $perfOutput 'presentmon.stderr.log') -Encoding utf8
    $perfMetadata.collector_exit_code = $perfCapture.ExitCode
    if ($perfMetadata.status -eq 'collector_timeout') { throw 'Owned PresentMon collector exceeded its bounded timeout.' }
    if ($perfCapture.ExitCode -ne 0) { throw "PresentMon failed with exit code $($perfCapture.ExitCode); inspect presentmon.stderr.log. No elevation attempted." }
    if (!(Test-Path $perfCsv) -or (Get-Item $perfCsv).Length -eq 0) { throw 'PresentMon produced no CSV.' }
    $perfMetadata.presentmon_csv_sha256 = (Get-FileHash $perfCsv -Algorithm SHA256).Hash.ToLowerInvariant()
    $perfMetadata.target_monitor_after = $null
    if (!$perfMetadata.target_window_retired_qpc) {
        try { $perfMetadata.target_monitor_after = [Tty7PerfMonitorV2]::Read($WindowHandle, [uint32]$TestProcessId) }
        catch {
            $perfMetadata.monitor_read_error = $_.Exception.Message
            $perfMetadata.target_window_retired_qpc = [Diagnostics.Stopwatch]::GetTimestamp()
        }
    }
    if ($perfMetadata.monitor_transition_detected -or ($perfMetadata.target_monitor_after -and
        ($perfMetadata.target_monitor_after.Device -ne $perfMonitor.Device -or
         $perfMetadata.target_monitor_after.NativeRefreshHz -ne $perfMonitor.NativeRefreshHz -or
         $perfMetadata.target_monitor_after.Dpi -ne $perfMonitor.Dpi))) { throw 'Target display mode, monitor or DPI changed during capture.' }
    $perfMetadata.monitor_observation_note = 'Samples establish only their recorded QPC points. Retirement or read failure preserves CSV but does not certify the unobserved tail; native active measurement and display evidence still require independent validation.'
    $perfMetadata.status = 'captured_unvalidated'
} catch {
    $perfMetadata.status = 'failed'
    $perfMetadata.error = $_.Exception.Message
    throw
} finally {
    $perfMetadata.finished_qpc = [Diagnostics.Stopwatch]::GetTimestamp()
    $perfMetadata.finished_utc = [DateTime]::UtcNow.ToString('o')
    # Preserve diagnostic artifacts even after ETW permission failures. A live
    # sidecar snapshot is not a finalized revision/display bridge.
    $perfMetadata.artifact_errors = @()
    foreach ($perfArtifact in @(
        @{ source = $RevisionSidecar; name = 'revisions.jsonl'; hash_key = 'revision_sidecar_sha256' },
        @{ source = $ProbeSidecar; name = 'probe-events.jsonl'; hash_key = 'probe_sidecar_sha256' },
        @{ source = $ProbeSummary; name = 'probe-summary.json'; hash_key = 'probe_summary_sha256' },
        @{ source = $SentinelEvidenceFile; name = 'sentinel.jsonl'; hash_key = 'sentinel_sha256' }
    )) {
        if (!$perfArtifact.source) { continue }
        try {
            $perfArtifactTarget = Join-Path $perfOutput $perfArtifact.name
            if (Test-Path -LiteralPath $perfArtifactTarget) { throw "Artifact already exists: $perfArtifactTarget" }
            Copy-Item -LiteralPath $perfArtifact.source -Destination $perfArtifactTarget
            $perfMetadata[$perfArtifact.hash_key] = (Get-FileHash $perfArtifactTarget -Algorithm SHA256).Hash.ToLowerInvariant()
        } catch { $perfMetadata.artifact_errors += $_.Exception.Message }
    }
    $perfMetadata | ConvertTo-Json -Depth 8 | Set-Content $perfMetadataPath -Encoding utf8
}
Write-Output "Capture preserved at $perfOutput; run analyze-presentmon.py with a verified revision sidecar."
