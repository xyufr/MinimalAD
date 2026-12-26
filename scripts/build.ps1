<#
.SYNOPSIS
    Builds MinimalAD.exe with the Windows service inside, and the benchmark tool.
.DESCRIPTION
    The service is built first. The build script of the user interface then embeds the file that the environment
    variable MINIMALAD_SERVICE_EXE points to.
.PARAMETER Jobs
    Number of parallel compiler processes. The default is up to Cargo.
#>
[CmdletBinding()]
param(
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release',
    [ValidateRange(0, 256)][int]$Jobs = 0
)

. (Join-Path $PSScriptRoot 'common.ps1')

$options = @('--locked')
if ($Configuration -eq 'Release') { $options += '--release' }
if ($Jobs -gt 0) { $options += @('--jobs', "$Jobs") }

Write-Host "=== Service and benchmark tool ($Configuration) ===" -ForegroundColor Cyan
Invoke-Tool cargo (@('build', '-p', 'minimalad-service', '-p', 'minimalad-benchmark') + $options)
$service = Get-BuiltFile 'minimalad-service.exe' $Configuration

Write-Host "=== MinimalAD.exe ===" -ForegroundColor Cyan
$before = $env:MINIMALAD_SERVICE_EXE
$env:MINIMALAD_SERVICE_EXE = $service
try { Invoke-Tool cargo (@('build', '-p', 'minimalad-ui') + $options) }
finally { $env:MINIMALAD_SERVICE_EXE = $before }

$program = Get-Item -LiteralPath (Get-BuiltFile 'MinimalAD.exe' $Configuration)
Write-Host ("Built {0} ({1:N2} MB)" -f $program.FullName, ($program.Length / 1MB)) -ForegroundColor Green
