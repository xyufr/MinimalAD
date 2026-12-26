# Shared by the other scripts. Works in Windows PowerShell 5.1 and PowerShell 7.

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot

# Runs a program from the repository root and stops the script when it fails.
function Invoke-Tool {
    param(
        [Parameter(Mandatory)][string]$Program,
        [string[]]$Arguments = @()
    )
    Write-Host "> $Program $($Arguments -join ' ')" -ForegroundColor DarkGray
    Push-Location $RepoRoot
    try {
        # Cargo reports its progress as errors. With "Stop" a redirected host would end the script at the first line.
        $ErrorActionPreference = 'Continue'
        & $Program @Arguments
        $code = $LASTEXITCODE
    }
    finally { Pop-Location }
    if ($code -ne 0) { throw "$Program failed with exit code $code." }
}

# target\native, as in .cargo\config.toml, unless CARGO_TARGET_DIR says otherwise.
function Get-TargetDirectory {
    $directory = $env:CARGO_TARGET_DIR
    if (-not $directory) { $directory = 'target\native' }
    if (-not [IO.Path]::IsPathRooted($directory)) { $directory = Join-Path $RepoRoot $directory }
    return [IO.Path]::GetFullPath($directory)
}

function Get-BuiltFile {
    param([string]$Name, [string]$Configuration)
    $file = Join-Path (Join-Path (Get-TargetDirectory) $Configuration.ToLowerInvariant()) $Name
    if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "$file is missing. Run scripts\build.ps1 first." }
    return $file
}

function Get-Sha256 {
    param([string]$Path)
    # Get-FileHash returns nothing under -WhatIf.
    $algorithm = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($Path)
    try { return [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
    finally { $stream.Dispose(); $algorithm.Dispose() }
}

# Resolves a path that does not have to exist yet, relative to the current directory.
function Resolve-FullPath {
    param([string]$Path)
    return $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
}

# Set-Content writes other encodings in PowerShell 5.1 than in 7.
function Write-Utf8 {
    param([string]$Path, [string]$Text)
    [IO.File]::WriteAllText($Path, $Text, (New-Object Text.UTF8Encoding $false))
}
