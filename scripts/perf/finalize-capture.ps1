[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$CaptureDirectory,
    [string]$ProbeSidecar,
    [string]$ProbeSummary,
    [string]$SentinelEvidenceFile,
    [string]$RevisionSidecar
)
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.Major -lt 7) { throw 'PowerShell 7 required.' }
if (!$ProbeSidecar -and !$ProbeSummary -and !$SentinelEvidenceFile -and !$RevisionSidecar) { throw 'Provide at least one finalized artifact.' }
if ([bool]$ProbeSidecar -ne [bool]$ProbeSummary) { throw 'Provide the flushed native sidecar and final summary together.' }
$perfCapture = (Resolve-Path -LiteralPath $CaptureDirectory).Path
$perfMetadataPath = Join-Path $perfCapture 'metadata.json'
$perfMetadata = Get-Content -Raw -LiteralPath $perfMetadataPath | ConvertFrom-Json -AsHashtable
if ($ProbeSummary) {
    $perfSummary = Get-Content -Raw -LiteralPath $ProbeSummary | ConvertFrom-Json
    if ($perfSummary.pid -ne $perfMetadata.test_pid -or $perfSummary.qpc_frequency -ne $perfMetadata.qpc_frequency) {
        throw 'Final probe summary must match the captured PID and QPC frequency.'
    }
    # Failure/drop facts are archived verbatim and invalidate evidence in analysis.
}
$perfArtifacts = @(
    @{ source = $ProbeSidecar; name = 'probe-events.jsonl'; hash_key = 'probe_sidecar_sha256' },
    @{ source = $ProbeSummary; name = 'probe-summary.json'; hash_key = 'probe_summary_sha256' },
    @{ source = $SentinelEvidenceFile; name = 'sentinel.jsonl'; hash_key = 'sentinel_sha256' },
    @{ source = $RevisionSidecar; name = 'revisions.jsonl'; hash_key = 'revision_sidecar_sha256' }
) | Where-Object source
# Validate all destinations/sources before copying. Never replace raw artifacts.
foreach ($perfArtifact in $perfArtifacts) {
    $perfArtifact.source = (Resolve-Path -LiteralPath $perfArtifact.source).Path
    $perfArtifact.destination = Join-Path $perfCapture $perfArtifact.name
    if (Test-Path -LiteralPath $perfArtifact.destination) { throw "Artifact already exists: $($perfArtifact.destination)" }
}
try {
    foreach ($perfArtifact in $perfArtifacts) {
        [IO.File]::Copy($perfArtifact.source, $perfArtifact.destination, $false)
        $perfMetadata[$perfArtifact.hash_key] = (Get-FileHash $perfArtifact.destination -Algorithm SHA256).Hash.ToLowerInvariant()
    }
    $perfMetadata.artifacts_finalized_utc = [DateTime]::UtcNow.ToString('o')
} catch {
    $perfMetadata.artifact_errors = @($perfMetadata.artifact_errors) + $_.Exception.Message
    throw
} finally {
    $perfMetadata | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $perfMetadataPath -Encoding utf8
}
Write-Output "Finalized artifacts attached to $perfCapture; display/revision validation remains required."
