<#
.SYNOPSIS
    Builds standalone single-file MinimalAD.exe with embedded MinimalAD.Service payload.
.DESCRIPTION
    When MinimalAD.exe is launched for the first time, it automatically elevates via UAC,
    extracts MinimalAD.Service to C:\Program Files\MinimalAD\service, registers and starts
    the MinimalADService Windows Service, configures tray auto-start and uninstall entries,
    and opens the MinimalAD WPF UI + System Tray + Windows 11 Taskbar Performance Monitor.
#>
[CmdletBinding()]
param(
    [switch]$SelfContained
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot
$DistDir = Join-Path $RepoRoot "dist"
$ServiceOut = Join-Path $DistDir "service"
$PayloadDir = Join-Path $RepoRoot "src\MinimalAD.UI\EmbeddedPayloads"
$PayloadZip = Join-Path $PayloadDir "service-payload.zip"
$SingleExeOut = Join-Path $DistDir "standalone"
$SetupOut = Join-Path $DistDir "setup"

# global.json is resolved from the current directory, so always run dotnet from the repo root.
# Otherwise a newer SDK may be picked up and publish a huge self-contained exe.
function Invoke-RepoDotnet {
    Push-Location $RepoRoot
    try { & dotnet @args } finally { Pop-Location }
}

Write-Host "=== [1/4] Publishing MinimalAD.Service (win-x64 Release) ===" -ForegroundColor Cyan
if (Test-Path $ServiceOut) { Remove-Item -Recurse -Force $ServiceOut }
Invoke-RepoDotnet publish "$RepoRoot\src\MinimalAD.Service\MinimalAD.Service.csproj" -c Release -r win-x64 --self-contained false -o $ServiceOut --nologo
if ($LASTEXITCODE -ne 0) { throw "Failed to publish MinimalAD.Service" }

Write-Host "=== [2/4] Packing embedded service-payload.zip ===" -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path $PayloadDir | Out-Null
if (Test-Path $PayloadZip) { Remove-Item -Force $PayloadZip }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory($ServiceOut, $PayloadZip, [System.IO.Compression.CompressionLevel]::Optimal, $false)

Write-Host "=== [3/4] Publishing single-file MinimalAD.exe ===" -ForegroundColor Cyan
if (Test-Path $SingleExeOut) { Remove-Item -Recurse -Force $SingleExeOut }
$scFlag = if ($SelfContained) { "true" } else { "false" }
$publishArgs = @(
    "publish", "$RepoRoot\src\MinimalAD.UI\MinimalAD.UI.csproj",
    "-c", "Release", "-r", "win-x64",
    "--self-contained", $scFlag,
    "-p:PublishSingleFile=true",
    "-p:IncludeNativeLibrariesForSelfExtract=true",
    "-p:DebugType=None",
    "-p:DebugSymbols=false",
    "-o", $SingleExeOut, "--nologo"
)
if ($SelfContained) { $publishArgs += "-p:EnableCompressionInSingleFile=true" }
Invoke-RepoDotnet @publishArgs
if ($LASTEXITCODE -ne 0) { throw "Failed to publish single-file MinimalAD.exe" }

Write-Host "=== [4/4] Publishing MinimalAD.Setup.exe (audit/benchmark/perf-benchmark) ===" -ForegroundColor Cyan
if (Test-Path $SetupOut) { Remove-Item -Recurse -Force $SetupOut }
Invoke-RepoDotnet publish "$RepoRoot\src\MinimalAD.Installer\MinimalAD.Installer.csproj" -c Release -r win-x64 --self-contained false -o $SetupOut --nologo
if ($LASTEXITCODE -ne 0) { throw "Failed to publish MinimalAD.Installer" }

$TargetExe = Join-Path $DistDir "MinimalAD.exe"
try {
    Copy-Item (Join-Path $SingleExeOut "MinimalAD.exe") $TargetExe -Force
    $exeInfo = Get-Item $TargetExe
    Write-Host ("Built standalone executable: {0} ({1:N2} MB)" -f $exeInfo.FullName, ($exeInfo.Length / 1MB)) -ForegroundColor Green
}
catch {
    $fallbackInfo = Get-Item (Join-Path $SingleExeOut "MinimalAD.exe")
    Write-Warning ("Could not overwrite locked {0} (another instance is running). New binary is ready at: {1} ({2:N2} MB)" -f $TargetExe, $fallbackInfo.FullName, ($fallbackInfo.Length / 1MB))
}
