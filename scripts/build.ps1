param(
    [ValidateSet("release", "release-size", "release-minsize", "debug")]
    [string]$Profile = "release"
)
$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    if (Test-Path "$env:USERPROFILE\.cargo\bin") {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    }
    Write-Host "Building MinimalAD Rust Native (profile: $Profile)..." -ForegroundColor Cyan
    if ($Profile -eq "debug") {
        cargo build --workspace
    } elseif ($Profile -eq "release") {
        cargo build --workspace --release
    } else {
        cargo build --workspace --profile $Profile
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Host "Build succeeded." -ForegroundColor Green
} finally {
    Pop-Location
}
