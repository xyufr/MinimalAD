<#
.SYNOPSIS
    Checks format and lints, and runs all tests. Nothing of an installed MinimalAD is touched.
.PARAMETER Package
    Only these crates, for example minimalad-update. The default is all of them.
.PARAMETER SkipLint
    Only runs the tests.
#>
[CmdletBinding()]
param(
    [string[]]$Package = @(),
    [switch]$SkipLint,
    [ValidateRange(0, 256)][int]$Jobs = 0
)

. (Join-Path $PSScriptRoot 'common.ps1')

$selection = @('--workspace')
$formatSelection = @('--all')
if ($Package.Count -gt 0) {
    $selection = @($Package | ForEach-Object { '-p'; $_ })
    $formatSelection = $selection
}
$options = @('--locked')
if ($Jobs -gt 0) { $options += @('--jobs', "$Jobs") }

if (-not $SkipLint) {
    Write-Host '=== Format ===' -ForegroundColor Cyan
    Invoke-Tool cargo (@('fmt') + $formatSelection + @('--', '--check', '--config', 'max_width=120,use_small_heuristics=Max'))
    Write-Host '=== Lints ===' -ForegroundColor Cyan
    Invoke-Tool cargo (@('clippy') + $selection + @('--all-targets') + $options + @('--', '-D', 'warnings'))
}
Write-Host '=== Tests ===' -ForegroundColor Cyan
Invoke-Tool cargo (@('test') + $selection + $options)
Write-Host 'All checks passed.' -ForegroundColor Green
