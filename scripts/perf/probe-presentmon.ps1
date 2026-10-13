[CmdletBinding()]
param([switch]$Child, [string]$ProbeDirectory)
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.Major -lt 7 -or !$IsWindows) { throw 'Windows PowerShell 7 required.' }
$perfRoot = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
if ($Child) {
    Add-Type -AssemblyName System.Windows.Forms
    $perfReferences = @((Get-ChildItem (Join-Path $PSHOME 'ref/*.dll')).FullName) +
        @([Windows.Forms.Form].Assembly.Location, [Drawing.Graphics].Assembly.Location)
    Add-Type -TypeDefinition @'
using System;
using System.Drawing;
using System.Windows.Forms;
public sealed class IsolatedPerfWindow : Form {
    readonly Timer timer = new Timer();
    readonly DateTime started = DateTime.UtcNow;
    int revision;
    protected override bool ShowWithoutActivation { get { return true; } }
    protected override CreateParams CreateParams {
        get { var p = base.CreateParams; p.ExStyle |= 0x08000000; return p; } // WS_EX_NOACTIVATE
    }
    public IsolatedPerfWindow() {
        Text = "[tty7-perf isolated] collector permission smoke";
        ShowInTaskbar = false;
        StartPosition = FormStartPosition.Manual;
        Location = new Point(0, 0); ClientSize = new Size(320, 120);
        DoubleBuffered = true;
        timer.Interval = 16;
        timer.Tick += delegate {
            if ((DateTime.UtcNow - started).TotalSeconds >= 20) { Close(); return; }
            ++revision; Invalidate();
        };
        timer.Start();
    }
    protected override void OnPaint(PaintEventArgs e) {
        e.Graphics.Clear(revision % 2 == 0 ? Color.Navy : Color.DarkGreen);
        e.Graphics.DrawString("Isolated ETW smoke; no input / focus\nRevision " + revision,
            SystemFonts.DefaultFont, Brushes.White, new PointF(8, 24));
        for (int bit = 0; bit < 26; ++bit) {
            bool white = bit == 0 || bit >= 2 && (revision & (1 << (bit - 2))) != 0;
            e.Graphics.FillRectangle(white ? Brushes.White : Brushes.Black, bit * 8, 0, 8, 8);
        }
    }
    protected override void Dispose(bool disposing) { if (disposing) timer.Dispose(); base.Dispose(disposing); }
}
'@ -ReferencedAssemblies $perfReferences
    $perfForm = [IsolatedPerfWindow]::new()
    $perfHandle = $perfForm.Handle.ToInt64()
    # Form must be shown before its visible HWND can be validated, without activating it.
    $perfForm.Show()
    [ordered]@{ test_pid = $PID; hwnd = $perfHandle; scale_factor = $perfForm.DeviceDpi / 96.0 } | ConvertTo-Json |
        Set-Content (Join-Path $ProbeDirectory 'probe-window.json') -Encoding utf8
    [Windows.Forms.Application]::Run($perfForm)
    exit
}
if ($ProbeDirectory) { throw 'ProbeDirectory is internal; normal preflight always writes beneath target/tmp/perf-tools.' }
$perfProbe = Join-Path $perfRoot ('target/tmp/perf-tools/preflight-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $perfProbe -Force | Out-Null
$perfStart = [Diagnostics.ProcessStartInfo]::new((Get-Command pwsh).Source)
$perfStart.UseShellExecute = $false
$perfStart.CreateNoWindow = $true
$perfStart.RedirectStandardOutput = $true
$perfStart.RedirectStandardError = $true
foreach ($perfArg in @('-NoProfile', '-STA', '-File', $PSCommandPath, '-Child', '-ProbeDirectory', $perfProbe)) {
    $perfStart.ArgumentList.Add($perfArg)
}
$perfChild = [Diagnostics.Process]::Start($perfStart)
$perfStdout = $perfChild.StandardOutput.ReadToEndAsync()
$perfStderr = $perfChild.StandardError.ReadToEndAsync()
$perfReady = Join-Path $perfProbe 'probe-window.json'
$perfDeadline = [DateTime]::UtcNow.AddSeconds(10)
$perfObserver = $null
$perfObserverOut = $null
$perfObserverErr = $null
try {
    while (!(Test-Path $perfReady) -and !$perfChild.HasExited -and [DateTime]::UtcNow -lt $perfDeadline) { Start-Sleep -Milliseconds 100 }
    if (!(Test-Path $perfReady)) { throw 'Isolated probe window did not become ready; inspect child.stderr.log.' }
    $perfWindow = Get-Content -Raw $perfReady | ConvertFrom-Json
    if ($perfWindow.test_pid -ne $perfChild.Id) { throw 'Probe PID does not match freshly created child.' }
    $perfObserverStart = [Diagnostics.ProcessStartInfo]::new((Get-Command pwsh).Source)
    $perfObserverStart.UseShellExecute = $false
    $perfObserverStart.CreateNoWindow = $true
    $perfObserverStart.RedirectStandardOutput = $true
    $perfObserverStart.RedirectStandardError = $true
    foreach ($perfArg in @('-NoProfile', '-File', (Join-Path $PSScriptRoot 'observe-sentinel.ps1'),
        '-TestProcessId', "$($perfChild.Id)", '-WindowHandle', "$($perfWindow.hwnd)",
        '-OutputFile', (Join-Path $perfProbe 'sentinel.jsonl'), '-OriginX', '0', '-OriginY', '0',
        '-ScaleFactor', $perfWindow.scale_factor.ToString([Globalization.CultureInfo]::InvariantCulture), '-Seconds', '3')) {
        $perfObserverStart.ArgumentList.Add($perfArg)
    }
    $perfObserver = [Diagnostics.Process]::Start($perfObserverStart)
    $perfObserverOut = $perfObserver.StandardOutput.ReadToEndAsync()
    $perfObserverErr = $perfObserver.StandardError.ReadToEndAsync()
    & (Join-Path $PSScriptRoot 'capture-presentmon.ps1') -TestProcessId $perfChild.Id -WindowHandle $perfWindow.hwnd `
        -OutputDirectory (Join-Path $perfProbe 'capture') -Tag final -Seconds 3 -Smoke -Scenario collector-permission-smoke
} finally {
    if ($perfObserver) {
        if (!$perfObserver.WaitForExit(10000)) { $perfObserver.Kill(); $perfObserver.WaitForExit() }
        $perfObserverOut.Result | Set-Content (Join-Path $perfProbe 'observer.stdout.log') -Encoding utf8
        $perfObserverErr.Result | Set-Content (Join-Path $perfProbe 'observer.stderr.log') -Encoding utf8
        [ordered]@{ exit_code = $perfObserver.ExitCode; proves_visible_display = $false } |
            ConvertTo-Json | Set-Content (Join-Path $perfProbe 'observer-result.json') -Encoding utf8
        $perfCaptureMetadata = Join-Path $perfProbe 'capture/metadata.json'
        $perfSentinelSource = Join-Path $perfProbe 'sentinel.jsonl'
        if ((Test-Path $perfCaptureMetadata) -and (Test-Path $perfSentinelSource)) {
            $perfCaptureData = Get-Content -Raw $perfCaptureMetadata | ConvertFrom-Json -AsHashtable
            $perfSentinelTarget = Join-Path $perfProbe 'capture/sentinel.jsonl'
            Copy-Item -LiteralPath $perfSentinelSource -Destination $perfSentinelTarget
            $perfCaptureData.sentinel_sha256 = (Get-FileHash $perfSentinelTarget -Algorithm SHA256).Hash.ToLowerInvariant()
            $perfCaptureData.sentinel_observer_exit_code = $perfObserver.ExitCode
            $perfCaptureData | ConvertTo-Json -Depth 8 | Set-Content $perfCaptureMetadata -Encoding utf8
        }
    }
    # Child owns a 20-second self-close timer; never terminate other windows or processes.
    if ($perfChild.WaitForExit(25000)) {
        $perfStdout.Result | Set-Content (Join-Path $perfProbe 'child.stdout.log') -Encoding utf8
        $perfStderr.Result | Set-Content (Join-Path $perfProbe 'child.stderr.log') -Encoding utf8
    }
    Write-Host "Preflight evidence: $perfProbe"
}
