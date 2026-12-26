param(
    [string]$InstallDir = "C:\Program Files\MinimalAD",
    [switch]$PurgeData,
    [switch]$Silent
)
$ErrorActionPreference = "Stop"
$exe = Join-Path $InstallDir "MinimalAD.exe"
if (-not (Test-Path $exe)) {
    $exe = Join-Path (Split-Path -Parent $PSScriptRoot) "dist\MinimalAD.exe"
}
$argsList = @("--uninstall", "--install-dir", $InstallDir)
if ($PurgeData) { $argsList += "--purge-data" }
if ($Silent) { $argsList += "--silent" }
Start-Process -FilePath $exe -ArgumentList $argsList -Verb RunAs -Wait
