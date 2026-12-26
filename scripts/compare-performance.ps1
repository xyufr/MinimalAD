$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $csPath = "benchmarks\results\csharp-baseline.json"
    $rsPath = "benchmarks\results\rust-native.json"
    if (-not (Test-Path $csPath) -or -not (Test-Path $rsPath)) {
        throw "Both $csPath and $rsPath must exist."
    }
    $cs = Get-Content $csPath -Raw | ConvertFrom-Json
    $rs = Get-Content $rsPath -Raw | ConvertFrom-Json
    $cmp = [ordered]@{
        generated_utc   = (Get-Date).ToUniversalTime().ToString("o")
        csharp_baseline = $cs
        rust_native     = $rs
    }
    if (Test-Path "benchmarks\results\live-process-comparison.json") {
        $cmp.live_processes = Get-Content "benchmarks\results\live-process-comparison.json" -Raw | ConvertFrom-Json
    }
    if (Test-Path "benchmarks\results\flyout-and-latency.json") {
        $cmp.flyout_and_latency = Get-Content "benchmarks\results\flyout-and-latency.json" -Raw | ConvertFrom-Json
    }
    if (Test-Path "benchmarks\results\profile-evaluation.json") {
        $cmp.profile_evaluation = Get-Content "benchmarks\results\profile-evaluation.json" -Raw | ConvertFrom-Json
    }
    $cmp | ConvertTo-Json -Depth 8 | Set-Content "benchmarks\results\comparison.json" -Encoding UTF8
    if (Test-Path "dist") {
        Copy-Item -Force "benchmarks\results\comparison.json" "dist\benchmark-report.json"
    }
    Write-Host "Wrote benchmarks\results\comparison.json" -ForegroundColor Green
} finally {
    Pop-Location
}
