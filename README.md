# MinimalAD — Lightweight Developer Antivirus and Taskbar Performance Monitor for Windows 11

**English** | [简体中文](README.zh-CN.md)

**MinimalAD** is a minimal, lightweight antivirus and system performance monitor for Windows 11 Pro x64, with built-in screenshot annotation, screen recording, startup program review, junk file cleanup and disk usage analysis. It is built with **C# + .NET 8 + WPF + Windows Service + native Win32/PDH/NT APIs** and designed for software development workflows such as **Visual Studio, MSBuild and .NET**.

> **On a Mac?** [MinimalAD for macOS](https://github.com/xyufr/MinimalAD-mac) is the native version for macOS 14 or later. It has the performance monitor and the screenshot tool, but no antivirus.

![MinimalAD disk usage tab, performance detail panel, screenshot toolbar and screen recording bar in the Sunny theme](docs/images/minimalad-overview.webp)

- **No bloat**: no ads, browser plugins, VPN or promotional pop-ups, and no Electron or WebView2.
- **Very low overhead**: the background antivirus service uses **`0.0000%`** CPU at steady-state idle (**`9.51 MB`** private memory). The **Taskbar Performance Monitor** module averages **`< 0.1%`** CPU and adds far less than **`15 MB`** of memory. That figure is for the module only: the whole tray app uses more, and most when the main window or the detail panel is open. It returns unused memory after they close.
- **Native Windows 11 taskbar monitoring (Taskbar Performance Monitor)**: inspired by TrafficMonitor, TaskbarMonitor and macOS Stats. It shows live metrics on the right side of the Windows 11 taskbar (**CPU / RAM / DEF** by default) without DLL injection or changes to the Explorer process. It supports **Compact / Standard / Graph** display modes, automatic light/dark switching, per-monitor DPI scaling, taskbars on secondary monitors and automatic recovery after Explorer restarts. A docked floating window and a system tray mode are available as fallbacks.
- **Dedicated Microsoft Defender (`MsMpEng.exe`) monitoring and alerts**: reads the CPU, memory and disk throughput of `MsMpEng.exe` in real time through native `NtQuerySystemInformation`, without administrator rights. It tracks 24-hour average and peak CPU, the running mode (`Active` / `Passive` / `Disabled` / `Unknown`) and real-time protection status. When Defender CPU stays above the limit (`>= 30%` for `10s` by default), it sends a Windows notification and records which development processes were active (Visual Studio / MSBuild / dotnet / NuGet).
- **Click-to-expand detail panel in the style of macOS Stats**: click the taskbar monitor to open a Fluent Design panel with per-core CPU usage, live CPU/RAM/GPU/DEF history charts (`60s` / `5m` / `30m` / `24h`), the top 10 processes by CPU, memory and disk I/O, Defender status, MinimalAD's own resource usage and a Task Manager shortcut.
- **Startup check**: the **Startup** tab lists programs that start at sign-in or boot, from the `Run` / `RunOnce` registry keys, startup folders and scheduled tasks, with publisher, signature, source and whether each is enabled. Scheduled tasks carry a label, because Task Manager does not list them. It points out facts worth a look, such as a missing file, no valid signature or a temporary folder; none of them means that a file is malicious. Only enabled items are shown by default; clear **Enabled only** to see the rest. You can open the file location, scan the file, or enable and disable an item. Disabling uses the same setting as Task Manager or Task Scheduler and deletes nothing; items for all users need administrator approval. Run-once items and Windows' own tasks cannot be switched. Services, store apps and other users are not covered.
- **System junk cleanup**: the **Cleanup** tab finds temporary files, the thumbnail cache, crash dumps and error reports, old Windows Update downloads and the recycle bin, with a description, location, size and file count for each. Scanning only reads; files are permanently deleted only after you select categories and confirm. Crash reports, update downloads and the recycle bin are not selected by default. Files in use, temporary files from the last 24 hours and everything behind links are kept, and the result says how much was freed and what was kept and why. System folders need administrator approval, both to see their size and to clean them. The registry, browser data, Documents, Downloads, `Windows.old`, restore points and developer caches are not touched.
- **Disk usage**: the **Disk usage** tab shows what takes up space on a drive or in a folder. Nothing is scanned until you click a drive, choose a folder or click **Start scan**, which starts with your user folder. The folder tree can be sorted and expanded, **Large files** lists the 250 largest files with details, and **File types** adds up the space by extension; click a type to see its largest files. Sizes are what files really take on the disk: compressed and cloud-only files count with their actual size, files with several hard links count once, and links are not followed. Scanning only reads. You can delete one item, or check several, after a confirmation: to the recycle bin, or permanently. If something is too large for the recycle bin, Windows asks before deleting it for good. Windows itself, `Program Files`, your user folder and similar folders cannot be deleted here. Folders that Windows shows only to administrators are missing from the numbers and are listed separately. The result is dropped when you close the window, to free its memory.
- **Three UI themes**: use the palette icon in the top-right corner of the main window to switch instantly between `Light` (default), `Sunny` (warm cream) and `Dark`. The choice is saved per user. The detail panel follows the UI theme when its own theme is set to `Auto`; the taskbar monitor still follows the Windows taskbar's light or dark mode.
- **Screenshot and annotation**: press `F1` (change it under **Overview → Capture Settings**, where you also choose the folders for screenshots and recordings), or use the tray menu or the **Screenshot** button. The shortcut starts with the active window selected (you can turn this off in Capture Settings); drag to select another area, then annotate it with shapes, arrows, pencil, highlighter, mosaic, text and eraser (with undo and redo), or read a color code with the color picker, then copy it, save it or pin it on top of other windows. The size, color and style you choose for each tool are kept for the next screenshot. Screenshots stay on your PC.
  - Click **Recognize text** (`Ctrl+T`) to turn the text in the selected area into editable text you can copy. This also works from the right-click menu of a pinned picture. It uses the offline text recognition built into Windows; add languages in Windows **Settings → Time & language → Language & region**. Small text, digits and punctuation can be misread, so check version numbers and error codes.
  - Select Mosaic to paint or drag a rectangle or ellipse. Hold `Shift` for a square or circle. The grid buttons set pixel size and the dots set brush width. For sensitive text, use the solid black box and check coverage before exporting. You can also blur a rectangle at three strengths or fill rectangles and ellipses with a palette or sampled color.
- **Scrolling screenshot**: select an area that scrolls and click the scrolling button in the toolbar. MinimalAD scrolls down to the end and joins everything into one tall picture; press `Esc` to stop earlier. The area then stays open: drag the handle on its lower edge or keep scrolling to include more, and click **Done** when it is complete. Save the picture as PNG, JPEG, BMP or an A4 PDF; very long ones (over 50 million pixels) are PDF only. Code boxes with their own scroll bar stay as they look on the page. Animated content can end it early, and programs that run as administrator cannot be scrolled.
- **Screen recording**: press `Ctrl+F1` (change it under **Overview → Capture Settings**), click **Record** next to the Screenshot button, or use the tray menu, then drag an area or click to choose the whole monitor. Until the recording starts, drag the edges or corners of the frame to resize the area, or the round handle in the middle to move it. Recording begins when you click **Start** on the small bar that appears, so you can prepare the windows first; `Ctrl+F1` also starts and then stops the recording. The bar shows the time and has pause, cancel and stop buttons; the bar and the frame around the area do not appear in the video. The result is an MP4 file (H.264 and AAC, up to 30 frames per second, with the mouse pointer) on your desktop or in the folder you chose under **Overview → Capture Settings**, and File Explorer shows it when you stop. **Cancel** or `Esc` ends the recording and moves the video to the recycle bin; while recording, other programs do not receive `Esc`. The video includes what the PC plays, but not the microphone; the speaker button on the bar mutes it. For demonstrations, the mouse button on the bar switches between two effects in the video, or turns them off: a colored halo around the pointer with a ring for every click (left red, right blue), or a lens without colors that smoothly enlarges the clicked place for about a second. The choice is kept for the next recording. Areas larger than about 4096 × 2304 pixels are scaled down.
- **Built-in updates**: the main window shows the version and tells you when a new one is on GitHub. After you confirm, MinimalAD downloads it, checks its SHA-256, installs it and restarts. The automatic check can be turned off; see [Update](#update).
- **Fully decoupled**: the performance monitor is independent of the antivirus service and works even if `MinimalADService` is not installed or not running.
- **Developer friendly**: a built-in cache for unchanged files (`6.9x` faster) and smart filtering of build artifacts in trusted development directories (skips `bin/`, `obj/`, `.vs/`, `.git/`, `.pdb`, `.ilk`, `.nupkg` and other intermediate files).
- **Real antivirus engines**: supports the official **Cisco Talos ClamAV Windows x64** (`clamscan.exe` / `freshclam.exe`, run on demand with no resident memory) and includes a fast **ClamAV-compatible format engine** (`.hsb` SHA-256, `.hdb` MD5, `.ndb` hex byte patterns, `.cvd`/`.cld` container parsing).
- **Strictly compliant, never fakes WSC status**: includes a read-only Windows Security Center compliance auditor that clearly reports Microsoft's official MVI / ELAM / AM-PPL requirements. It never uses undocumented interfaces or tampers with Microsoft Defender.

---

## Download and Install

Requirements: Windows 11 x64 and the **.NET 8 Desktop Runtime** (not bundled with the app):

```powershell
winget install Microsoft.DotNet.DesktopRuntime.8
```

1. Download `MinimalAD.exe` from [Releases](https://github.com/xyufr/MinimalAD/releases/latest).
2. Double-click it and approve the administrator prompt. The app installs itself to `C:\Program Files\MinimalAD`, registers the `MinimalADService` background service, and sets itself to start minimized to the tray when you sign in. If you decline the prompt, it runs in standalone mode without the background service.
3. From then on, open it from `C:\Program Files\MinimalAD\MinimalAD.exe`. The installer does not create any shortcuts, and you can delete the downloaded file.

The app is not digitally signed, so Windows may show a SmartScreen warning. Before running it, you can check the file against the SHA-256 on the release page:

```powershell
Get-FileHash .\MinimalAD.exe
```

> **Keep Microsoft Defender turned on.** The built-in signature database currently has only 16 basic entries and is not a replacement for Defender.

### Language and Theme

In the top-right corner of the main window, the globe icon switches the language (English / French / Simplified Chinese, English by default) and the palette icon switches the theme (Light / Sunny / Dark, Light by default). Both take effect immediately and are saved automatically.

### Update

Click **Check for updates** next to the version number at the top of the main window. MinimalAD also asks GitHub for the latest version shortly after it starts and then once a day, and shows a notification when there is a new one; clear **Overview → Check for updates automatically** to turn this off. Nothing is downloaded until you click **Update to v…** and confirm. The download is checked against the SHA-256 published on GitHub, then Windows asks for administrator approval, and MinimalAD updates the app and the background service and restarts with your settings kept. If you decline the prompt, the current version keeps running.

Version 1.0.2 and earlier have no update button. To update those, or to update by hand, exit MinimalAD from the tray, then reinstall as administrator using the new `MinimalAD.exe`. This updates both the app and the background service, and keeps your existing settings:

```powershell
Start-Process .\MinimalAD.exe -ArgumentList '--install-service-only' -Verb RunAs
```

Double-clicking the new version only opens the new UI; it does not update the installed background service.

### Uninstall

Uninstall MinimalAD from Windows **Settings → Apps → Installed apps**, or run `MinimalAD.exe --uninstall`. Settings, signatures and quarantined files are kept in `C:\ProgramData\MinimalAD` by default; add `--purge-data` to delete them too.

---

## Important Technical Notice: Windows Security Center (WSC) and Microsoft Defender Disabled Mode

Based on a review of Microsoft's official documentation and testing on Windows 11 Pro Build 26200, **an independent or open-source project cannot meet Microsoft's mandatory requirements for registering a third-party antivirus with WSC**:

1. It must join the **Microsoft Virus Initiative (MVI)**, which includes annual certification by an independent lab, and sign an NDA to get write access to the private WSC Provider SDK.
2. The registering service process must run as **Protected Process Light (`AM-PPL`)**.
3. It must ship an **ELAM kernel driver** that is WHQL-signed by Microsoft and carries the Early Launch EKU (`1.3.6.1.4.1.311.61.4.1`) and an `MSELAMCERTINFOID` resource.

MinimalAD therefore **never fakes WSC status or bypasses security mechanisms**, and does not force Microsoft Defender off. For the full findings, and for Microsoft's recommended and compliant way to speed things up with **Windows 11 Dev Drive + Defender Performance Mode**, see [docs/WSC_INTEGRATION_RESEARCH.md](docs/WSC_INTEGRATION_RESEARCH.md).

---

## Project Structure

```text
MinimalAD/
├── MinimalAD.sln                        # Full Visual Studio 2022/2026 solution
├── Directory.Build.props                # Shared net8.0-windows7.0 / win-x64 build settings
├── global.json                          # .NET 8 SDK version
├── signatures/                          # Basic ClamAV-compatible signatures (.hsb/.hdb/.ndb/manifest.json)
├── src/
│   ├── MinimalAD.Core/                  # Engines, signature parsing and updates, scan cache, dev directory filtering, quarantine, read-only WSC audit, native performance collectors and ring buffers (Performance/), screenshot selection, undo, recognized-text, picture joining and PDF logic (Screenshot/), disk usage scan and deletion rules (DiskUsage/), update check and download (Update/)
│   ├── MinimalAD.Service/               # Windows Service (MinimalADService) + Named Pipe IPC
│   ├── MinimalAD.UI/                    # WPF UI + tray icon (NotifyIcon) + Windows 11 taskbar monitor and Fluent detail panel (Performance/) + screenshot overlay, scrolling capture and text recognition (Screenshot/) + screen recording (Recording/) + disk usage tab (DiskUsage/) + UI themes (Themes/) + English, French and Chinese strings (Localization/)
│   └── MinimalAD.Installer/             # Install / uninstall / WSC audit / EICAR test / performance and stability benchmarks (MinimalAD.Setup.exe)
├── installer/
│   ├── Build-SingleExe.ps1              # Builds the single-file MinimalAD.exe with the embedded service payload
│   ├── Install-MinimalAD.ps1            # Builds and installs (optionally with the official ClamAV x64 ZIP)
│   ├── Uninstall-MinimalAD.ps1          # Full cleanup and Defender re-check
│   ├── Set-DefenderCpuLimit5.ps1        # Limits Microsoft Defender scan CPU to 5%
│   └── MinimalAD.wxs                    # WiX Toolset v4 MSI definition
├── tests/
│   └── MinimalAD.Tests/                 # xUnit unit and integration tests (antivirus core, performance monitor, screenshot and update logic)
└── docs/
    ├── WSC_INTEGRATION_RESEARCH.md      # Microsoft WSC / MVI / ELAM / AM-PPL requirements and technical blockers
    ├── ACCEPTANCE_TEST_REPORT.md        # Antivirus acceptance tests with CPU/memory/disk comparison
    └── PERFORMANCE_MONITOR_TEST_REPORT.md # Taskbar Performance Monitor tests and 30-minute stability report
```

The documents in `docs/` are currently available in Chinese only.

---

## Build and Test from Source

Prerequisites: Windows 11 x64 + .NET 8 SDK (or Visual Studio 2022 17.8+).

```powershell
# 1. Build the single-file MinimalAD.exe (embeds the Windows Service; the first launch requests UAC, then installs and registers the service)
.\installer\Build-SingleExe.ps1
# Output: dist\MinimalAD.exe (about 2 MB). If that file is in use, the new build is only in dist\standalone\MinimalAD.exe

# 2. Build the full solution and run the tests
dotnet build MinimalAD.sln -c Release
dotnet test tests\MinimalAD.Tests\MinimalAD.Tests.csproj -c Release

# 3. Command-line options (dist\MinimalAD.exe)
.\dist\MinimalAD.exe                     # First run installs and registers MinimalADService, then opens the main window and tray icon
.\dist\MinimalAD.exe --minimized         # Start minimized to the system tray
.\dist\MinimalAD.exe --no-auto-install   # Skip the automatic service install and open in standalone mode
.\dist\MinimalAD.exe --install-service-only   # Install or update the app and service, then exit (run from an administrator terminal)
.\dist\MinimalAD.exe --uninstall         # Remove the service, startup entry and program files (requests UAC)
.\dist\MinimalAD.exe --uninstall --purge-data   # Uninstall and delete settings, signatures and quarantined files

# 4. Self-checks and benchmarks
.\dist\setup\MinimalAD.Setup.exe audit
.\dist\setup\MinimalAD.Setup.exe eicar-test
.\dist\setup\MinimalAD.Setup.exe benchmark
.\dist\setup\MinimalAD.Setup.exe perf-benchmark --seconds 60   # CPU/memory/handle/live-metric benchmark of the performance monitor
```

---

## Taskbar Performance Monitor

- **Native taskbar integration with zero injection**: a native Win32 layered window (`UpdateLayeredWindow` + DIB Section) is embedded to the left of the tray area in `Shell_TrayWnd`, without modifying the Explorer process or injecting DLLs. If the system does not allow this, it automatically falls back to a floating window docked to the taskbar (`FloatingDocked`) or to tray mode (`TrayOnly`).
- **Seven types of real system metrics (only CPU / RAM / DEF shown by default)**:
  - `CPU`: total usage (`GetSystemTimes`), live boost frequency (`CallNtPowerInformation` + PDH), temperature (low-frequency ACPI sensor, `N/A` when unavailable), and per-core usage in the detail panel (`NtQuerySystemInformation`).
  - `RAM`: usage and used/total capacity (`GlobalMemoryStatusEx`).
  - `GPU`: usage and video memory (Windows GPU PDH counters + DXGI, loaded on demand), and temperature (optional `nvml.dll` loaded dynamically; no dependency and no administrator rights needed).
  - `SSD`: live read/write speed (PDH `PhysicalDisk`) and temperature (low-frequency NVMe/SATA IOCTL sampling, `N/A` when unavailable).
  - `NET`: live download/upload speed (`GetIfTable2` 64-bit physical adapter counters).
  - `DEF`: dedicated monitoring of `MsMpEng.exe` (CPU, memory and disk I/O read through `NtQuerySystemInformation`, which works on AM-PPL processes without administrator rights), 24-hour average/peak CPU, running mode (Active/Passive/Disabled/Unknown), real-time protection status, and a high-usage alert log (correlated with Visual Studio / MSBuild / dotnet / NuGet).
  - `AV`: CPU and memory used by MinimalAD itself (UI + Windows Service).
- **Three display modes and customization**: `Compact` (numbers only), `Standard` (name + value + progress bar) and `Graph` (name + value + mini live chart). You can drag to reorder metrics, customize colors, font and spacing, set the refresh interval (`500ms` / `1000ms` / `2000ms` / `5000ms`) and history retention (`1h`–`24h`), export history to CSV, and restore the defaults. For measured results, see [docs/PERFORMANCE_MONITOR_TEST_REPORT.md](docs/PERFORMANCE_MONITOR_TEST_REPORT.md).

### Optional: Build an `.msi` Installer with WiX v4

```powershell
wix build installer\MinimalAD.wxs -arch x64 -d ServiceDir=dist\service -d UiDir=dist\ui -o dist\MinimalAD-1.0.11-x64.msi
```
