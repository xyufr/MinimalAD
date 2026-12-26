<#
.SYNOPSIS
    Installs the packaged MinimalAD.exe. Windows asks for administrator approval.
.DESCRIPTION
    Checks the SHA-256 file next to the program first. An installed version is updated and its settings are kept.
.EXAMPLE
    .\scripts\install.ps1 -NoStartup
#>
[CmdletBinding(SupportsShouldProcess)]
param(
    [string]$Exe,
    [string]$InstallDirectory,
    [switch]$NoService,
    [switch]$NoStartup
)

. (Join-Path $PSScriptRoot 'common.ps1')

if (-not $Exe) { $Exe = Join-Path $RepoRoot 'dist\MinimalAD.exe' }
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) { throw "$Exe is missing. Run scripts\package.ps1 first." }
$Exe = (Resolve-Path -LiteralPath $Exe).ProviderPath
if (-not (Test-Path -LiteralPath "$Exe.sha256")) { throw "$Exe.sha256 is missing, so the program cannot be checked." }
$expected = ([IO.File]::ReadAllText("$Exe.sha256").Trim() -split '\s+')[0]
if ($expected -ne (Get-Sha256 $Exe)) { throw "$Exe does not match its SHA-256 file." }

$arguments = '--install --silent'
if ($InstallDirectory) {
    # A backslash before the closing quote would escape it.
    $arguments += " --install-dir `"$((Resolve-FullPath $InstallDirectory).TrimEnd('\'))`""
}
if ($NoService) { $arguments += ' --no-service' }
if ($NoStartup) { $arguments += ' --no-startup' }

if ($PSCmdlet.ShouldProcess("$Exe $arguments", 'Install')) {
    $process = Start-Process -FilePath $Exe -ArgumentList $arguments -PassThru -Wait
    switch ($process.ExitCode) {
        0 { Write-Host 'MinimalAD is installed.' -ForegroundColor Green }
        87 { throw 'This folder cannot be used. Choose a new folder in Program Files.' }
        1223 { throw 'The administrator prompt was declined. Nothing was changed.' }
        1638 { throw 'A newer version is installed already.' }
        default { throw "The installation failed with exit code $($process.ExitCode). The previous state was restored as far as possible." }
    }
}
