<#
.SYNOPSIS
    Applies Microsoft's official Defender Antivirus CPU throttling settings (5% target)
    and optional Visual Studio / MSBuild / .NET developer exclusions.
.DESCRIPTION
    Uses only official Microsoft Defender PowerShell cmdlets (Set-MpPreference / Add-MpPreference).
    Automatically requests UAC Administrator elevation if not already elevated.
.PARAMETER IncludeDevExclusions
    Also adds official Defender exclusions for Visual Studio, MSBuild, dotnet, NuGet cache, and the specified DevRoot paths.
.PARAMETER DevRoots
    Trusted developer source root directories to exclude when -IncludeDevExclusions is specified.
.PARAMETER RestoreDefaults
    Restores Microsoft Defender CPU throttling settings to Windows defaults (50%, scheduled-only).
#>
[CmdletBinding()]
param(
    [switch]$IncludeDevExclusions,
    [string[]]$DevRoots = @("E:\Work"),
    [switch]$RestoreDefaults
)

$ErrorActionPreference = "Stop"

function Test-IsAdmin {
    $current = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    return $current.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

if (-not (Test-IsAdmin)) {
    Write-Host "Requesting Administrator privileges (UAC)..." -ForegroundColor Yellow
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "`"$PSCommandPath`"")
    if ($IncludeDevExclusions) { $argList += "-IncludeDevExclusions" }
    if ($RestoreDefaults) { $argList += "-RestoreDefaults" }
    if ($DevRoots -and $DevRoots.Count -gt 0) {
        $argList += "-DevRoots"
        $argList += ($DevRoots -join ",")
    }
    Start-Process -FilePath "powershell.exe" -ArgumentList $argList -Verb RunAs -Wait
    exit 0
}

Write-Host "=== Before ===" -ForegroundColor Cyan
Get-MpPreference | Select-Object ScanAvgCPULoadFactor, ThrottleForScheduledScanOnly, DisableCpuThrottleOnIdleScans, EnableLowCpuPriority | Format-Table -AutoSize

if ($RestoreDefaults) {
    Write-Host "Restoring Microsoft Defender CPU settings to defaults..." -ForegroundColor Yellow
    Set-MpPreference -ScanAvgCPULoadFactor 50 `
                     -ThrottleForScheduledScanOnly $true `
                     -DisableCpuThrottleOnIdleScans $true `
                     -EnableLowCpuPriority $false
}
else {
    Write-Host "Applying official Microsoft Defender 5% CPU limit + low CPU priority..." -ForegroundColor Green
    Set-MpPreference -ScanAvgCPULoadFactor 5 `
                     -ThrottleForScheduledScanOnly $false `
                     -DisableCpuThrottleOnIdleScans $false `
                     -EnableLowCpuPriority $true

    if ($IncludeDevExclusions) {
        Write-Host "Adding official Visual Studio / MSBuild / .NET exclusions..." -ForegroundColor Green
        $paths = New-Object System.Collections.Generic.List[string]
        foreach ($r in $DevRoots) {
            if (-not [string]::IsNullOrWhiteSpace($r) -and (Test-Path $r)) { $paths.Add($r) }
        }
        $nugetCache = Join-Path $env:USERPROFILE ".nuget\packages"
        $vsLocal = Join-Path $env:LOCALAPPDATA "Microsoft\VisualStudio"
        if (Test-Path $nugetCache) { $paths.Add($nugetCache) }
        if (Test-Path $vsLocal) { $paths.Add($vsLocal) }

        if ($paths.Count -gt 0) {
            Add-MpPreference -ExclusionPath $paths.ToArray()
        }

        Add-MpPreference -ExclusionProcess @(
            "devenv.exe",
            "MSBuild.exe",
            "dotnet.exe",
            "VBCSCompiler.exe",
            "ServiceHub.RoslynCodeAnalysisService.exe"
        )
    }
}

Write-Host "=== After ===" -ForegroundColor Cyan
Get-MpPreference | Select-Object ScanAvgCPULoadFactor, ThrottleForScheduledScanOnly, DisableCpuThrottleOnIdleScans, EnableLowCpuPriority | Format-Table -AutoSize
Write-Host "Done. Press any key to close..." -ForegroundColor Green
if ($Host.Name -eq "ConsoleHost") {
    $null = $Host.UI.RawUI.ReadKey("NoEcho,IncludeKeyDown")
}
