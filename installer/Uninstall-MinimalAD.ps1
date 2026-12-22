<#
.SYNOPSIS
    Cleanly uninstalls MinimalAD from Windows 11 Pro x64 and audits Windows Security Center / Microsoft Defender.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = "C:\Program Files\MinimalAD",
    [switch]$PurgeData
)

$ErrorActionPreference = "Stop"

function Test-IsAdmin {
    $current = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    return $current.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

if (-not (Test-IsAdmin)) {
    throw "Please run Uninstall-MinimalAD.ps1 from an elevated (Administrator) PowerShell prompt."
}

$SetupExe = Join-Path $InstallDir "setup\MinimalAD.Setup.exe"
if (-not (Test-Path $SetupExe)) {
    $RepoRoot = Split-Path -Parent $PSScriptRoot
    $SetupExe = Join-Path $RepoRoot "dist\setup\MinimalAD.Setup.exe"
}

if (Test-Path $SetupExe) {
    $argsList = @("uninstall", "--install-dir", $InstallDir)
    if ($PurgeData) { $argsList += "--purge-data" }
    & $SetupExe @argsList
    if ($LASTEXITCODE -ne 0) { throw "MinimalAD uninstaller returned exit code $LASTEXITCODE" }
}
else {
    Write-Warning "MinimalAD.Setup.exe not found; performing direct service and file cleanup..."
    sc.exe stop MinimalADService | Out-Null
    Start-Sleep -Seconds 1
    sc.exe delete MinimalADService | Out-Null
    Get-Process MinimalAD, MinimalAD.UI, MinimalAD.Service -ErrorAction SilentlyContinue | Stop-Process -Force
    Remove-ItemProperty -Path "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run" -Name "MinimalADTray" -ErrorAction SilentlyContinue
    Remove-ItemProperty -Path "HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Run" -Name "MinimalADMonitor" -ErrorAction SilentlyContinue
    Remove-Item -Path "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MinimalAD" -Recurse -Force -ErrorAction SilentlyContinue
    if (Test-Path $InstallDir) { Remove-Item -Path $InstallDir -Recurse -Force }
    if ($PurgeData -and (Test-Path "$env:ProgramData\MinimalAD")) {
        Remove-Item -Path "$env:ProgramData\MinimalAD" -Recurse -Force
    }
}

Write-Host "=== Post-Uninstall Defender & Security Center Verification ===" -ForegroundColor Cyan
try {
    Get-CimInstance -Namespace root/SecurityCenter2 -ClassName AntivirusProduct |
        Select-Object displayName, productState, pathToSignedProductExe | Format-Table -AutoSize
    Get-MpComputerStatus |
        Select-Object AMRunningMode, AntivirusEnabled, RealTimeProtectionEnabled, AntivirusSignatureVersion | Format-List
}
catch {
    Write-Warning "Could not query SecurityCenter2/Defender status: $_"
}
