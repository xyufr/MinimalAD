<#
.SYNOPSIS
    Measures a MinimalAD.exe and writes benchmarks\results\<Label>.json.
.DESCRIPTION
    Scenarios: startup, main-window (open and idle), background (only tray and taskbar) and performance-panel. Only on
    request: open-close (main window, 100 times) and overlay (screenshot with F1 and Escape). Leave the keyboard and the
    mouse alone during these two.
    The program is started with --test-instance and --no-auto-install, and closed afterwards. An installed copy keeps
    running, but takes part in the load of the PC.

    The native version gets a temporary data folder. The C# version does not know that setting: it reads the real
    settings in ProgramData, and talks to the installed service.
.PARAMETER Exe
    The program to measure. The default is the release build in the target folder.
.EXAMPLE
    .\scripts\benchmark.ps1 -Exe .\csharp\MinimalAD.exe -Label csharp-baseline -Seconds 60
#>
[CmdletBinding()]
param(
    [string]$Exe,
    [ValidatePattern('^[\w.-]+$')][string]$Label = 'rust-native-claude',
    [string]$OutputDirectory,
    [ValidateRange(1, 604800)][int]$Seconds = 10,
    [ValidateRange(0, 3600)][int]$Warmup = 3,
    [ValidateRange(1, 1000)][int]$Runs = 5,
    [ValidateSet('startup', 'main-window', 'background', 'performance-panel', 'open-close', 'overlay')]
    [string[]]$Scenario = @('startup', 'main-window', 'background', 'performance-panel'),
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release'
)

. (Join-Path $PSScriptRoot 'common.ps1')

if ($Exe) { $Exe = (Resolve-Path -LiteralPath $Exe).ProviderPath } else { $Exe = Get-BuiltFile 'MinimalAD.exe' $Configuration }
if ($OutputDirectory) { $results = Resolve-FullPath $OutputDirectory } else { $results = Join-Path $RepoRoot 'benchmarks\results' }
New-Item -ItemType Directory -Force -Path $results | Out-Null
$tool = Get-BuiltFile 'minimalad-benchmark.exe' $Configuration
$result = Join-Path $results "$Label.json"

# Measured into a new file first, so that a failure keeps the last complete result.
$new = "$result.new"
if (Test-Path -LiteralPath $new) { Remove-Item -LiteralPath $new }
$common = @('--exe', $Exe, '--json', $new, '--label', $Label, '--append')
$watch = @('process') + $common + @('--seconds', "$Seconds", '--warmup', "$Warmup")
try {
    switch ($Scenario) {
        'startup' { Invoke-Tool $tool (@('startup') + $common + @('--name', 'startup', '--runs', "$Runs")) }
        'main-window' { Invoke-Tool $tool ($watch + @('--name', 'main-window')) }
        'background' { Invoke-Tool $tool ($watch + @('--name', 'background', '--args', '--minimized')) }
        'performance-panel' {
            Invoke-Tool $tool ($watch + @('--name', 'performance-panel', '--args', '--minimized --show-performance'))
        }
        'open-close' {
            Invoke-Tool $tool (@('open-close') + $common + @('--name', 'open-close', '--args', '--minimized', '--runs', '100'))
        }
        'overlay' {
            Invoke-Tool $tool (@('overlay') + $common + @('--name', 'overlay', '--args', '--minimized', '--runs', '10'))
        }
    }
    Move-Item -LiteralPath $new -Destination $result -Force
}
finally { if (Test-Path -LiteralPath $new) { Remove-Item -LiteralPath $new } }
Write-Host "Results are in $result" -ForegroundColor Green
