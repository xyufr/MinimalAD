<#
.SYNOPSIS
    Builds (or uses published artifacts) and installs MinimalAD on Windows 11 Pro x64.
.DESCRIPTION
    Publishes MinimalAD.Service, MinimalAD.UI, and MinimalAD.Setup, installs to C:\Program Files\MinimalAD,
    registers the MinimalADService Windows Service, enables system tray startup, and adds an entry to Add/Remove Programs.
    Optionally extracts a downloaded official ClamAV Windows x64 zip into C:\Program Files\MinimalAD\clamav.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = "C:\Program Files\MinimalAD",
    [string]$ClamAvZipPath = "",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

function Test-IsAdmin {
    $current = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    return $current.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

if (-not (Test-IsAdmin)) {
    throw "Please run Install-MinimalAD.ps1 from an elevated (Administrator) PowerShell prompt."
}

$RepoRoot = Split-Path -Parent $PSScriptRoot
$DistDir = Join-Path $RepoRoot "dist"

# global.json is resolved from the current directory, so always run dotnet from the repo root.
# Otherwise a newer SDK may be picked up and publish a huge self-contained exe.
function Invoke-RepoDotnet {
    Push-Location $RepoRoot
    try { & dotnet @args } finally { Pop-Location }
}

if (-not $SkipBuild) {
    Write-Host "=== Publishing MinimalAD (.NET 8 win-x64 Release) ===" -ForegroundColor Cyan
    if (Test-Path $DistDir) { Remove-Item -Recurse -Force $DistDir }
    New-Item -ItemType Directory -Path $DistDir | Out-Null

    Invoke-RepoDotnet publish "$RepoRoot\src\MinimalAD.Service\MinimalAD.Service.csproj" -c Release -r win-x64 --self-contained false -o "$DistDir\service"
    if ($LASTEXITCODE -ne 0) { throw "Failed to publish MinimalAD.Service" }

    Invoke-RepoDotnet publish "$RepoRoot\src\MinimalAD.UI\MinimalAD.UI.csproj" -c Release -r win-x64 --self-contained false -o "$DistDir\ui"
    if ($LASTEXITCODE -ne 0) { throw "Failed to publish MinimalAD.UI" }

    Invoke-RepoDotnet publish "$RepoRoot\src\MinimalAD.Installer\MinimalAD.Installer.csproj" -c Release -r win-x64 --self-contained false -o "$DistDir\setup"
    if ($LASTEXITCODE -ne 0) { throw "Failed to publish MinimalAD.Installer" }
}

$SetupExe = Join-Path $DistDir "setup\MinimalAD.Setup.exe"
if (-not (Test-Path $SetupExe)) {
    throw "Setup executable not found at $SetupExe. Run without -SkipBuild first."
}

Write-Host "=== Running MinimalAD.Setup.exe install ===" -ForegroundColor Cyan
& $SetupExe install --source $DistDir --install-dir $InstallDir
if ($LASTEXITCODE -ne 0) { throw "MinimalAD installation failed with exit code $LASTEXITCODE" }

if (-not [string]::IsNullOrWhiteSpace($ClamAvZipPath) -and (Test-Path $ClamAvZipPath)) {
    Write-Host "=== Extracting official ClamAV x64 binaries to $InstallDir\clamav ===" -ForegroundColor Cyan
    $clamDest = Join-Path $InstallDir "clamav"
    New-Item -ItemType Directory -Force -Path $clamDest | Out-Null
    Expand-Archive -Path $ClamAvZipPath -DestinationPath $clamDest -Force
}

Write-Host "=== Launching MinimalAD System Tray UI ===" -ForegroundColor Green
Start-Process -FilePath (Join-Path $InstallDir "ui\MinimalAD.exe") -ArgumentList "--minimized"
Write-Host "MinimalAD installed successfully to $InstallDir." -ForegroundColor Green
