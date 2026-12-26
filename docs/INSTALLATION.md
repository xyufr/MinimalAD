# Installing and removing MinimalAD

MinimalAD needs Windows 11 x64. It is one file and needs no runtime. Download it from the
[releases](https://github.com/xyufr/MinimalAD/releases/latest), or build it: `.\scripts\package.ps1` writes
`dist\MinimalAD.exe`.

> **The program is not signed.** There is no code signing certificate, so SmartScreen may warn, and the administrator
> prompt names an unknown publisher. Compare the hash before you start a copy that you did not build yourself:
> `Get-FileHash .\MinimalAD.exe` must give the value in `MinimalAD.exe.sha256`.

## Install

1. Start `MinimalAD.exe` and choose the folder, the protection service and the start with Windows.
2. Click **Install** and approve the administrator prompt.

**Run without installing** opens the program at once. Everything works except real-time protection, which needs the
service. When the installation fails or is cancelled, the steps so far are undone.

An installed C# version is replaced: its settings, signatures and quarantine are kept, and a copy of its `config.json`
is made before the change. A newer version is never replaced by an older one.

## Portable copy

Extract `MinimalAD-portable.zip` and start the program. All data stays in the folder `data` next to it, and the file
`portable.txt` must stay there. The start with Windows and the service are not available. To remove it, exit MinimalAD
from the tray icon and delete the folder.

## Update

**Check for updates** on the settings page asks GitHub for the newest release. The download starts after you confirm. Its
size and SHA-256 are compared with the published values, and the file is checked again by the installation that runs as
administrator. When the update fails, the previous version is put back and started.

By hand: start the new `MinimalAD.exe`, or run `.\scripts\install.ps1`.

## Remove

Open Windows **Settings → Apps → Installed apps → MinimalAD → Uninstall**, or run `MinimalAD.exe --uninstall`.

| | Without options | With `--purge-data` |
|---|---|---|
| Program, service, start with Windows, list of installed apps | removed | removed |
| `C:\ProgramData\MinimalAD`: settings, signatures, quarantine, log | kept | **deleted for good** |
| `HKCU\Software\MinimalAD`: theme, shortcuts, tool choices | kept | deleted |

Removing MinimalAD changes nothing in Microsoft Defender. If you used **Set 5% CPU cap**, click **Restore Defender
defaults** on the overview first.

## Command line

| Option | Effect |
|---|---|
| `--minimized` | Starts in the tray, as at sign-in |
| `--no-auto-install` | Opens without offering the installation |
| `--portable` | Keeps all data in `data` next to the program |
| `--install` | Installs. Add `--silent`, `--install-dir <folder>`, `--no-service` or `--no-startup` |
| `--install-service-only` | Installs or updates without a window; needs an administrator terminal |
| `--uninstall` | Removes. Add `--silent` or `--purge-data` |
| `--check-service --status-file <file>` | Writes whether the service is contained, installed and running |

`--silent` shows no window of MinimalAD, but Windows still asks for approval unless the terminal is elevated.

| Exit code | Meaning |
|---:|---|
| 0 | Done |
| 1 | Failed, or something could not be removed |
| 5 | Administrator rights are missing |
| 87 | This folder cannot be used |
| 1223 | The administrator prompt was declined |
| 1602 | Cancelled |
| 1638 | A newer version is installed |

The scripts do the same and check the hash first: `.\scripts\install.ps1` and `.\scripts\uninstall.ps1 [-PurgeData]`.
Both accept `-WhatIf`.

## What has been tested

Installing, updating, rolling back and removing are covered by automated tests with a replaced registry, service manager
and folders. With administrator rights, version 2.0.0 was installed once over the C# version 1.0.11 on a real PC: program,
service and settings were in place afterwards. **A real update, rollback and removal have not been run.**
