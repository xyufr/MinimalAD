<#
.SYNOPSIS
    Uninstalls MinimalAD. Windows asks for administrator approval.
.PARAMETER PurgeData
    Also deletes settings, quarantine, history and signatures. This cannot be undone.
#>
[CmdletBinding(SupportsShouldProcess, ConfirmImpact = 'High')]
param([switch]$PurgeData)

. (Join-Path $PSScriptRoot 'common.ps1')

$key = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\MinimalAD'
if (-not (Test-Path -LiteralPath $key)) { throw 'MinimalAD is not installed.' }
$directory = (Get-ItemProperty -LiteralPath $key).InstallLocation
$exe = Join-Path $directory 'MinimalAD.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw "$exe is missing. Uninstall MinimalAD in the Windows settings." }

$arguments = "--uninstall --silent --install-dir `"$($directory.TrimEnd('\'))`""
$what = 'Uninstall and keep settings and quarantine'
if ($PurgeData) {
    $arguments += ' --purge-data'
    $what = 'Uninstall and DELETE settings, quarantine, history and signatures'
}
if ($PSCmdlet.ShouldProcess($directory, $what)) {
    $process = Start-Process -FilePath $exe -ArgumentList $arguments -PassThru -Wait
    switch ($process.ExitCode) {
        0 { Write-Host 'MinimalAD is uninstalled. Its folder disappears within a minute.' -ForegroundColor Green }
        1223 { throw 'The administrator prompt was declined. Nothing was changed.' }
        default { throw "Uninstalling ended with exit code $($process.ExitCode). Some files may be left in $directory." }
    }
}
