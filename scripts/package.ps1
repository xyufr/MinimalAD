param(
    [ValidateSet("release", "release-size", "release-minsize")]
    [string]$Profile = "release"
)
$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    if (Test-Path "$env:USERPROFILE\.cargo\bin") {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    }
    $targetSub = if ($Profile -eq "release") { "release" } else { $Profile }

    # 1. Build Windows Service first so it can be embedded directly inside single-EXE MinimalAD.exe
    Write-Host "[1/4] Building minimalad-service ($Profile)..." -ForegroundColor Cyan
    if ($Profile -eq "release") {
        cargo build -p minimalad-service --release
    } else {
        cargo build -p minimalad-service --profile $Profile
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $embedDir = Join-Path $repoRoot "crates\minimalad-ui\embedded"
    New-Item -ItemType Directory -Force -Path $embedDir | Out-Null
    $embedExe = Join-Path $embedDir "MinimalAD.Service.exe"
    Copy-Item -Force "target\$targetSub\minimalad-service.exe" $embedExe
    (Get-Item $embedExe).LastWriteTimeUtc = [DateTime]::UtcNow

    # 2. Build single-EXE MinimalAD.exe with embedded service payload
    Write-Host "[2/4] Building single-EXE MinimalAD.exe ($Profile)..." -ForegroundColor Cyan
    if ($Profile -eq "release") {
        cargo build -p minimalad-ui --release
    } else {
        cargo build -p minimalad-ui --profile $Profile
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    # 3. Assemble dist/
    Write-Host "[3/4] Assembling dist/ artifacts..." -ForegroundColor Cyan
    $distDir = Join-Path $repoRoot "dist"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    $exeOut = Join-Path $distDir "MinimalAD.exe"
    Copy-Item -Force "target\$targetSub\MinimalAD.exe" $exeOut

    $hash = (Get-FileHash -Algorithm SHA256 $exeOut).Hash.ToLowerInvariant()
    Set-Content -Path "$exeOut.sha256" -Value "$hash  MinimalAD.exe" -Encoding Ascii

    # 4. Build Portable ZIP
    Write-Host "[4/4] Creating dist/MinimalAD-portable.zip..." -ForegroundColor Cyan
    $portStage = Join-Path $distDir "_portable_stage"
    if (Test-Path $portStage) { Remove-Item -Recurse -Force $portStage }
    New-Item -ItemType Directory -Force -Path "$portStage\signatures" | Out-Null
    Copy-Item -Force $exeOut "$portStage\MinimalAD.exe"
    Copy-Item -Force "signatures\*" "$portStage\signatures\"
    $zipPath = Join-Path $distDir "MinimalAD-portable.zip"
    if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
    Compress-Archive -Path "$portStage\*" -DestinationPath $zipPath -CompressionLevel Optimal
    Remove-Item -Recurse -Force $portStage

    if (Test-Path "benchmarks\results\comparison.json") {
        Copy-Item -Force "benchmarks\results\comparison.json" (Join-Path $distDir "benchmark-report.json")
    }

    $sizeMb = [Math]::Round((Get-Item $exeOut).Length / 1MB, 2)
    Write-Host "Packaged dist\MinimalAD.exe ($sizeMb MB) SHA-256: $hash" -ForegroundColor Green
} finally {
    Pop-Location
}
