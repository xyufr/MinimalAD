param(
    [int]$Seconds = 15
)
$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    if (Test-Path "$env:USERPROFILE\.cargo\bin") {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    }
    cargo build --release -p minimalad-benchmark
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    New-Item -ItemType Directory -Force -Path "benchmarks\results" | Out-Null
    & "target\release\minimalad-benchmark.exe" --seconds $Seconds --out "benchmarks\results\rust-native.json"
} finally {
    Pop-Location
}
