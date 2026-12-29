# MinimalAD — Lightweight Antivirus and Performance Monitor for Windows 11

**English** | [简体中文](README.zh-CN.md)

MinimalAD puts a taskbar performance monitor, on-demand and real-time virus scanning, disk usage, clean-up, startup
check, screenshots and screen recording into one small program. This branch is **MinimalAD Rust Native**: a complete
rewrite in Rust that draws its own interface with Direct2D and DirectWrite. It needs no .NET, WebView or other runtime.

> **On a Mac?** [MinimalAD for macOS](https://github.com/xyufr/MinimalAD-mac) has the performance monitor and the
> screenshot tool, but no antivirus.

![Overview of MinimalAD with live values and Defender settings](docs/images/rust-native-claude/main-light-en.png)

| Sunny, French | Dark, Chinese |
|---|---|
| ![Overview in the Sunny theme in French](docs/images/rust-native-claude/main-sunny-fr.png) | ![Overview in the Dark theme in Chinese](docs/images/rust-native-claude/main-dark-zh.png) |

> **Keep Microsoft Defender turned on.** The built-in signature database has only 16 basic entries and does not replace
> Defender.

## Compared with the C# version

| Measured on the same PC | C# 1.0.11 | Rust 2.0.0 |
|---|---:|---:|
| In the tray with the taskbar strip, private memory | 45.0 MB | **9.7 MB** |
| Protection service, private memory | 11.3 MB | **2.9 MB** |
| Main window open, private memory | 95.9 MB | **64.0 MB** |
| Warm start until the window is visible | 1192 ms | **293 ms** |
| Main window from the tray again | **64 ms** | 180 ms |
| Recording 1080p at 30 FPS, CPU | 14.9 % | **1.9 %** |
| Program file | 2.5 MB and .NET 8 | 5.5 MB, nothing else |

Disk scans are about equally fast. Some targets were missed and some tests are still open:
[performance](docs/PERFORMANCE_COMPARISON.md), [memory](docs/MEMORY_ANALYSIS.md),
[stability](docs/STABILITY_REPORT.md), [features](docs/FEATURE_PARITY.md).

## Features

### Performance monitor

![Taskbar strip with seven values](docs/images/rust-native-claude/strip-standard.png)

- **On the taskbar**: CPU, memory and Defender by default; GPU, drive, network and MinimalAD itself on request. Three
  styles, free order, colors and font. The strip is a separate window: nothing is injected into Explorer.
- **[Detail panel](docs/images/rust-native-claude/panel-sunny-en.png)**: cores, charts from 60 seconds to 24 hours,
  temperatures, and the ten programs that use most CPU, memory or disk.
- **Defender alerts** when `MsMpEng.exe` uses much CPU for a while, with the development tools that were running.
- **Defender scan settings**: limit scans to 5 % CPU, exclude build folders of trusted development directories, and
  restore the defaults. Defender itself is never turned off.
- Export to CSV, and a [developer overlay](docs/images/rust-native-claude/developer-overlay-dark-en.png) with the
  program's own use.

### Antivirus

- Built-in engine for ClamAV signatures (`.hsb`, `.hdb`, `.ndb`, `.cvd`, `.cld`), or an official ClamAV for Windows that
  you install yourself and that runs on demand.
- Real-time protection of chosen folders by the service, quarantine with restore, and signature feeds over HTTPS.
- A cache for unchanged files, and a filter that skips build output in trusted development folders.

### Disk usage, clean-up and startup

![Map of the space used by a folder](docs/images/rust-native-claude/disk-map-dark-en.png)

- **Disk usage**: folder tree, map, the 250 largest files and file types, by the space really used. Files go to the
  recycle bin or are deleted for good after a confirmation. Windows, `Program Files` and your user folder are protected.
- **[Clean-up](docs/images/rust-native-claude/cleanup-sunny-en.png)**: temporary files, thumbnails, crash reports, old
  update downloads and the recycle bin. Nothing is deleted before you choose and confirm. Recent files and files in use
  stay. Browser data, documents and developer caches are never touched.
- **[Startup](docs/images/rust-native-claude/startup-light-zh.png)**: programs from the registry, startup folders and
  scheduled tasks, with publisher and signature. Switch them off without deleting anything.

### Screenshots and recording

![Screenshot with annotations and toolbar](docs/images/rust-native-claude/screenshot-light-en.png)

- **Screenshot** with `F1`: shapes, arrows, pencil, highlighter, mosaic, text, eraser and color picker. Copy, save, pin
  on top, or recognize the text without internet.
- **Scrolling screenshot** as PNG, JPEG, BMP or a PDF with A4 pages.
- **[Recording](docs/images/rust-native-claude/recording-ready-light-en.png)** with `Ctrl+F1`: an area or a monitor, 30
  or 60 FPS, PC sound but never the microphone, and pointer effects. The result is an MP4 file. `Esc` cancels.

Both shortcuts can be changed on the **Screenshot** page. Everything stays on your PC.

## Install

Download `MinimalAD.exe` from the [releases](https://github.com/xyufr/MinimalAD/releases/latest), start it and click
**Install**, or choose **Run without installing**. `MinimalAD-portable.zip` keeps all data in its own folder. Versions
before 2.0 are the C# version. You can also [build the program](#build-and-test) yourself.

The program is **not signed**, because there is no certificate. SmartScreen may warn. It was installed once on a
real PC, over the C# version; updating and removing have only been tested automatically. More about installing, updating, removing and the
command line: [docs/INSTALLATION.md](docs/INSTALLATION.md).

An update from the C# version keeps settings, signatures and quarantine.

## Windows Security Center

MinimalAD does not register as an antivirus in Windows Security, and does not pretend to. Microsoft requires membership
in the Microsoft Virus Initiative, a service that runs as a protected process, and a signed kernel driver. An independent
project cannot meet these requirements. The page **Antivirus → WSC audit** shows the state and only reads. Details:
[docs/WSC_INTEGRATION_RESEARCH.md](docs/WSC_INTEGRATION_RESEARCH.md) (Chinese).

## Build and test

You need Windows 11 x64, the current stable [Rust](https://rustup.rs) for `x86_64-pc-windows-msvc`, and the C++ build
tools of Visual Studio with a Windows SDK.

```powershell
.\scripts\test.ps1       # Format, lints and all tests
.\scripts\build.ps1      # target\native\release\MinimalAD.exe
.\scripts\package.ps1    # dist\: program, SHA-256, portable ZIP, benchmark report
```

---

## Taskbar Performance Monitor

- **Native taskbar integration with zero injection**: a native Win32 layered window (`UpdateLayeredWindow` + DIB Section) lies above the taskbar, to the left of the tray area, without modifying the Explorer process or injecting DLLs. It is a window of its own, so the taskbar keeps working even when MinimalAD is busy. It can also float with its own background (`FloatingDocked`) or show only a tray tooltip (`TrayOnly`).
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
wix build installer\MinimalAD.wxs -arch x64 -d ServiceDir=dist\service -d UiDir=dist\ui -o dist\MinimalAD-1.0.12-x64.msi
```

## Project

| Folder | Content |
|---|---|
| `crates/` | The Rust version; [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) explains it |
| `assets/`, `signatures/` | Texts in three languages, icons, basic signatures |
| `scripts/`, `benchmarks/` | Build, tests, packages, measurements and their results |
| `src/`, `tests/`, `installer/` | The C# version, unchanged, as the reference |
| `docs/` | Reports. Those about the C# version are in Chinese |
