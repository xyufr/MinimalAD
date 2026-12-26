<#
.SYNOPSIS
    Compares two results of scripts\benchmark.ps1 and writes comparison.json and comparison.md next to them.
.PARAMETER BaselineExe
    Measures this program first and overwrites the baseline with it.
.PARAMETER CurrentExe
    Measures this program first and overwrites the current result with it.
.EXAMPLE
    .\scripts\compare-performance.ps1 -BaselineExe .\csharp\MinimalAD.exe -CurrentExe .\dist\MinimalAD.exe
#>
[CmdletBinding()]
param(
    [string]$BaselineExe,
    [string]$CurrentExe,
    [ValidatePattern('^[\w.-]+$')][string]$BaselineLabel = 'csharp-baseline',
    [ValidatePattern('^[\w.-]+$')][string]$CurrentLabel = 'rust-native-claude',
    [string]$ResultDirectory,
    [ValidateRange(1, 604800)][int]$Seconds = 10,
    [ValidateRange(1, 1000)][int]$Runs = 5,
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release'
)

. (Join-Path $PSScriptRoot 'common.ps1')

if ($ResultDirectory) { $results = Resolve-FullPath $ResultDirectory } else { $results = Join-Path $RepoRoot 'benchmarks\results' }
$sides = @(
    @{ Exe = $BaselineExe; Label = $BaselineLabel }
    @{ Exe = $CurrentExe; Label = $CurrentLabel }
)
foreach ($side in $sides) {
    if ($side.Exe) {
        & (Join-Path $PSScriptRoot 'benchmark.ps1') -Exe $side.Exe -Label $side.Label -OutputDirectory $results `
            -Seconds $Seconds -Runs $Runs -Configuration $Configuration
    }
    if (-not (Test-Path -LiteralPath (Join-Path $results "$($side.Label).json"))) {
        throw "There is no result $($side.Label).json in $results. Measure it with scripts\benchmark.ps1."
    }
}
Invoke-Tool (Get-BuiltFile 'minimalad-benchmark.exe' $Configuration) @(
    'compare'
    (Join-Path $results "$BaselineLabel.json")
    (Join-Path $results "$CurrentLabel.json")
    '--json', (Join-Path $results 'comparison.json')
    '--markdown', (Join-Path $results 'comparison.md')
)
