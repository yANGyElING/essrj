param([string]$Destination)
$ErrorActionPreference = 'Stop'
# Pin the official standalone executable; no installer or global configuration.
$perfRoot = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
if (!$Destination) { $Destination = Join-Path $perfRoot 'target/tmp/perf-tools' }
$perfAllowed = [IO.Path]::GetFullPath((Join-Path $perfRoot 'target/tmp/perf-tools'))
$perfDestination = [IO.Path]::GetFullPath($Destination)
if ($perfDestination -ne $perfAllowed) { throw 'Download destination must be target/tmp/perf-tools.' }
$perfVersion = '2.6.0'
$perfName = "PresentMon-$perfVersion-x64.exe"
$perfUrl = "https://github.com/GameTechDev/PresentMon/releases/download/v$perfVersion/$perfName"
$perfHash = 'b2a706bc6ad475749e3b7e3409263aa1e6906d45bdcf993f6dbc0f660188f1af'
New-Item -ItemType Directory -Path $perfDestination -Force | Out-Null
$perfPath = Join-Path $perfDestination $perfName
$perfDownloadOccurred = $false
if (!(Test-Path $perfPath)) {
    $perfTemporary = "$perfPath." + [guid]::NewGuid().ToString('N') + '.download'
    try {
        Invoke-WebRequest -Uri $perfUrl -OutFile $perfTemporary
        if ((Get-FileHash $perfTemporary -Algorithm SHA256).Hash.ToLowerInvariant() -ne $perfHash) {
            throw 'Release asset SHA256 does not match the locally pinned official-download hash.'
        }
        Move-Item $perfTemporary $perfPath
        $perfDownloadOccurred = $true
    } finally {
        if (Test-Path $perfTemporary) { Remove-Item -LiteralPath $perfTemporary }
    }
}
if ((Get-FileHash $perfPath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $perfHash) {
    throw 'Existing PresentMon executable SHA256 mismatch.'
}
[ordered]@{
    version = $perfVersion; url = $perfUrl; sha256 = $perfHash; executable = $perfPath
    verified_utc = [DateTime]::UtcNow.ToString('o'); downloaded_this_run = $perfDownloadOccurred
    hash_provenance = 'SHA256 measured from the official GitHub release asset downloaded for this task; pinned for reproducibility. Not an independently retrieved publisher checksum or signature.'
    publisher_checksum_verified = $false
} | ConvertTo-Json | Set-Content (Join-Path $perfDestination 'presentmon-download.json') -Encoding utf8
Write-Output $perfPath
