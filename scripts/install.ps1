param(
    [string]$InstallDir = "C:\Program Files\MinimalAD",
    [switch]$Silent
)
$ErrorActionPreference = "Stop"
$exe = Join-Path (Split-Path -Parent $PSScriptRoot) "dist\MinimalAD.exe"
if (-not (Test-Path $exe)) { throw "dist\MinimalAD.exe not found. Run .\scripts\package.ps1 first." }
$argsList = @("--install-service-only", "--install-dir", $InstallDir)
if ($Silent) { $argsList += "--silent" }
Start-Process -FilePath $exe -ArgumentList $argsList -Verb RunAs -Wait
