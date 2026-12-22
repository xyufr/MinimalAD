<#
.SYNOPSIS
    Builds standalone single-file MinimalAD.exe with embedded MinimalAD.Service payload.
.DESCRIPTION
    When MinimalAD.exe is launched for the first time, it automatically elevates via UAC,
    extracts MinimalAD.Service to C:\Program Files\MinimalAD\service, registers and starts
    the MinimalADService Windows Service, configures tray auto-start and uninstall entries,
    and opens the MinimalAD WPF UI + System Tray.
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

Write-Host "=== [1/3] Publishing MinimalAD.Service (win-x64 Release) ===" -ForegroundColor Cyan
if (Test-Path $ServiceOut) { Remove-Item -Recurse -Force $ServiceOut }
dotnet publish "$RepoRoot\src\MinimalAD.Service\MinimalAD.Service.csproj" -c Release -r win-x64 --self-contained false -o $ServiceOut --nologo
if ($LASTEXITCODE -ne 0) { throw "Failed to publish MinimalAD.Service" }

Write-Host "=== [2/3] Packing embedded service-payload.zip ===" -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path $PayloadDir | Out-Null
if (Test-Path $PayloadZip) { Remove-Item -Force $PayloadZip }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[System.IO.Compression.ZipFile]::CreateFromDirectory($ServiceOut, $PayloadZip, [System.IO.Compression.CompressionLevel]::Optimal, $false)

Write-Host "=== [3/3] Publishing single-file MinimalAD.exe ===" -ForegroundColor Cyan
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
& dotnet @publishArgs
if ($LASTEXITCODE -ne 0) { throw "Failed to publish single-file MinimalAD.exe" }

Copy-Item (Join-Path $SingleExeOut "MinimalAD.exe") (Join-Path $DistDir "MinimalAD.exe") -Force
$exeInfo = Get-Item (Join-Path $DistDir "MinimalAD.exe")
Write-Host ("Built standalone executable: {0} ({1:N2} MB)" -f $exeInfo.FullName, ($exeInfo.Length / 1MB)) -ForegroundColor Green
