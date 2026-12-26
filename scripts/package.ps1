<#
.SYNOPSIS
    Builds MinimalAD and writes the files for a release to dist\.
.DESCRIPTION
    Creates MinimalAD.exe, MinimalAD.exe.sha256, MinimalAD-portable.zip and, when results of the benchmark exist,
    benchmark-report.json. Files with these names that this script did not write are moved to dist\previous-<time>\
    first. Nothing is published.
.PARAMETER SkipBuild
    Uses what scripts\build.ps1 built before.
.PARAMETER AllowIncomplete
    Packages a program that does not contain the service. Only for testing this script.
#>
[CmdletBinding()]
param(
    [ValidateSet('Release', 'Debug')][string]$Configuration = 'Release',
    [string]$OutputDirectory,
    [string]$BenchmarkResult,
    [switch]$SkipBuild,
    [switch]$AllowIncomplete,
    [ValidateRange(0, 256)][int]$Jobs = 0
)

. (Join-Path $PSScriptRoot 'common.ps1')

if ($OutputDirectory) { $dist = Resolve-FullPath $OutputDirectory } else { $dist = Join-Path $RepoRoot 'dist' }
if (-not $BenchmarkResult) { $BenchmarkResult = Join-Path $RepoRoot 'benchmarks\results\rust-native-claude.json' }
$manifestPath = Join-Path $dist 'package-manifest.json'

if (-not $SkipBuild) { & (Join-Path $PSScriptRoot 'build.ps1') -Configuration $Configuration -Jobs $Jobs }
$program = Get-BuiltFile 'MinimalAD.exe' $Configuration

# Asks the program itself whether the service is inside. Without it nobody could install this build.
function Test-ServiceIncluded {
    param([string]$Path)
    $status = Join-Path ([IO.Path]::GetTempPath()) "minimalad-status-$([Guid]::NewGuid().ToString('N')).txt"
    $dataBefore = $env:MINIMALAD_DATA_DIR
    $env:MINIMALAD_DATA_DIR = "$status.data"
    try {
        $process = Start-Process -FilePath $Path -ArgumentList "--check-service --status-file `"$status`"" -PassThru -WindowStyle Hidden
        if (-not $process.WaitForExit(20000)) {
            $process.Kill()
            throw "$Path does not answer to --check-service."
        }
        return (Test-Path -LiteralPath $status) -and
            ([IO.File]::ReadAllText($status) -match 'EmbeddedServicePayload=True')
    }
    finally {
        $env:MINIMALAD_DATA_DIR = $dataBefore
        foreach ($path in $status, "$status.data") {
            if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
        }
    }
}

if (-not (Test-ServiceIncluded $program)) {
    if (-not $AllowIncomplete) { throw "$program does not contain the service. Build it with scripts\build.ps1." }
    Write-Warning 'This package does not contain the service.'
}

New-Item -ItemType Directory -Force -Path $dist | Out-Null

# What an earlier run of this script wrote, by name and hash.
$own = @{}
if (Test-Path -LiteralPath $manifestPath) {
    try {
        foreach ($file in @((Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json).files)) {
            $own[$file.name] = $file.sha256
        }
    }
    catch { Write-Warning "$manifestPath cannot be read, so all existing files are kept." }
}
$foreign = @(Get-ChildItem -LiteralPath $dist -File |
    Where-Object { $_.Name -like 'MinimalAD*.*' -or $_.Name -eq 'benchmark-report.json' } |
    Where-Object { -not $own.ContainsKey($_.Name) -or $own[$_.Name] -ne (Get-Sha256 $_.FullName) })
if ($foreign.Count -gt 0) {
    $previous = Join-Path $dist ('previous-' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
    New-Item -ItemType Directory -Path $previous | Out-Null
    foreach ($file in $foreign) { Move-Item -LiteralPath $file.FullName -Destination $previous }
    Write-Host "Moved $($foreign.Count) existing file(s) to $previous" -ForegroundColor Yellow
}

Write-Host '=== Packaging ===' -ForegroundColor Cyan
$exe = Join-Path $dist 'MinimalAD.exe'
$written = @('MinimalAD.exe', 'MinimalAD.exe.sha256', 'MinimalAD-portable.zip')
$stage = Join-Path ([IO.Path]::GetTempPath()) "minimalad-package-$([Guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $stage | Out-Null
try {
    Copy-Item -LiteralPath $program -Destination $exe -Force
    # The format of sha256sum, which ends lines without a carriage return.
    Write-Utf8 "$exe.sha256" "$(Get-Sha256 $exe)  MinimalAD.exe`n"

    Copy-Item -LiteralPath $exe -Destination $stage
    [IO.File]::WriteAllBytes((Join-Path $stage 'portable.txt'), [byte[]]@())
    Write-Utf8 (Join-Path $stage 'README.txt') (@(
            'MinimalAD portable'
            ''
            'Start MinimalAD.exe. Nothing is installed, and all data stays in the folder "data" next to it.'
            'Keep the file portable.txt: it turns portable mode on.'
            'Real-time protection needs the Windows service, which only the installed version has.'
            'To remove MinimalAD, exit it from its tray icon and delete this folder.'
            ''
        ) -join "`r`n")
    $zip = Join-Path $dist 'MinimalAD-portable.zip'
    if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip)
}
finally { Remove-Item -LiteralPath $stage -Recurse -Force }

$report = Join-Path $dist 'benchmark-report.json'
if (Test-Path -LiteralPath $BenchmarkResult) {
    Copy-Item -LiteralPath $BenchmarkResult -Destination $report -Force
    $written += 'benchmark-report.json'
}
else {
    # An own report from an earlier run would belong to another build.
    if (Test-Path -LiteralPath $report) { Remove-Item -LiteralPath $report }
    Write-Warning "There is no $BenchmarkResult, so the package has no benchmark report. Run scripts\benchmark.ps1."
}

$files = @($written | ForEach-Object {
        $path = Join-Path $dist $_
        [pscustomobject]@{ name = $_; bytes = (Get-Item -LiteralPath $path).Length; sha256 = Get-Sha256 $path }
    })
Write-Utf8 $manifestPath ([pscustomobject]@{ configuration = $Configuration; files = $files } | ConvertTo-Json -Depth 4)
$files | Format-Table -AutoSize | Out-String | Write-Host
Write-Host "Packages are in $dist" -ForegroundColor Green
