# MinimalAD Rust Native — Lightweight Native Windows 11 Performance Monitor, Developer Antivirus & System Suite

**English** | [简体中文](README.zh-CN.md)

**MinimalAD Rust Native** (`v2.0.0`, `rust-native` branch) is a ground-up pure **Rust (Edition 2024)** native Windows 11 x64 rewrite of MinimalAD — replacing C# / .NET 8 / WPF with direct **Win32 + Direct3D 11 + DXGI Flip Model + Direct2D 1.1 + DirectWrite + Media Foundation + WASAPI + Offline WinRT OCR**.

- **Zero external runtimes**: single **`2.97 MB`** standalone `MinimalAD.exe` (statically linked CRT, embedded `MinimalAD.Service.exe`). No `.NET 8 Runtime`, no `WebView2`, no `Electron`, no `Chromium`.
- **80% lower resident background memory**: **`2.88 MB`** Windows Service idle + **`5.55 MB`** Tray & Native Taskbar Monitor = **`8.43 MB`** total resident Private Bytes (`0.0000%` steady idle CPU, `13` GDI / `7` USER objects) vs `41–43 MB` in the C# v1.0.11 baseline.
- **Instant native launch**: **`119.5 ms`** median startup to interactive GPU-accelerated Fluent UI (`109–124 ms` typical vs `382–897 ms` in C#).
- **100% feature parity + new native capabilities**: interactive **Squarified Disk Treemap**, built-in **Developer Performance Overlay HUD**, AVX2/SSE2 runtime **SIMD image engine** (`5.48×` faster 4K diff), and full C# `config.json` / HKCU / quarantine migration.

> **C# Baseline Preserved**: The original C# + .NET 8 + WPF codebase remains intact on the `main` branch as a functional and performance reference.
> **On a Mac?** [MinimalAD for macOS](https://github.com/xyufr/MinimalAD-mac) is the native macOS 14+ companion.

---

## Visual Showcase (Real Direct2D + DirectWrite Renders)

| Light Theme (Overview) | Sunny Theme (Overview) | Dark Theme (Overview) |
| :---: | :---: | :---: |
| ![Overview Light](docs/images/rust-native/01-overview-light.png) | ![Overview Sunny](docs/images/rust-native/02-overview-sunny.png) | ![Overview Dark](docs/images/rust-native/03-overview-dark.png) |

| Performance & Live Charts | Interactive Disk Treemap | macOS Stats-Style Flyout |
| :---: | :---: | :---: |
| ![Performance](docs/images/rust-native/04-performance-dark.png) | ![Disk Treemap](docs/images/rust-native/05-disk-treemap-sunny.png) | ![Performance Flyout](docs/images/rust-native/14-performance-flyout-sunny.png) |

| Windows 11 Taskbar Modes | Native One-Click Installer | Developer Performance HUD |
| :---: | :---: | :---: |
| ![Taskbar Modes](docs/images/rust-native/15-taskbar-monitor-modes.png) | ![Installer](docs/images/rust-native/16-native-installer.png) | ![Dev HUD](docs/images/rust-native/17-developer-perf-hud.png) |

---

## Core Features

- **Native GPU Fluent UI Engine (`minimalad-renderer`, `minimalad-ui`)**: Direct3D 11 + DXGI `FLIP_DISCARD` + Direct2D 1.1 + DirectWrite (`Segoe UI Variable`), DWM Mica / rounded corners, 25 custom vector icons (zero emojis), Light / Sunny / Dark live theme switching, English / French / Simplified Chinese (`573` keys), Per-Monitor V2 HiDPI (`100%–200%`), event-driven rendering (no idle 60 FPS spin), WARP software fallback, automatic GPU device-lost recovery, and complete GPU surface release when minimized to tray.
- **Windows 11 Native Taskbar Performance Monitor & Flyout (`minimalad-performance`)**: `Shell_TrayWnd` layered DIB window with **zero Explorer DLL injection**, Compact / Standard / Graph modes, Widgets avoidance, secondary monitor taskbars, `TaskbarCreated` auto-recovery, `FloatingDocked` and `TrayOnly` fallbacks, real `GetSystemTimes` / `GlobalMemoryStatusEx` / `NtQuerySystemInformation` / `CallNtPowerInformation` / `GetIfTable2` / lazy PDH / DXGI / dynamic `nvml.dll` telemetry, Defender (`MsMpEng.exe`) AM-PPL monitoring & high-CPU dev spike correlation, 3-tier fixed ring buffers (`60s / 5m / 30m / 24h`), and click-to-expand Flyout with per-core bars and Top 10 CPU/RAM/Disk processes.
- **Developer Performance Overlay HUD**: Off by default (zero background cost); toggle via Settings or `Ctrl+Shift+F12` to inspect MinimalAD's own live CPU%, Private Bytes, Working Set, Private Working Set, Peak Memory, Threads, Handles, GDI/USER Objects, FPS, Frame/Render/Sample latency, Startup Time, IPC latency, and CSV/JSON export.
- **High-Speed Disk Usage Analyzer & Treemap (`minimalad-disk`)**: Compact `u32` arena + UTF-8 string pool + `FileIdBothDirectoryInfo` + `GetCompressedFileSizeW` (~`289,000 files/sec`), hard-link deduplication, reparse/OneDrive cloud placeholder safety, interactive Squarified Treemap, Top-250 Large Files, File Types, Pause/Cancel, and protected-path safe deletion / Recycle Bin.
- **System Cleanup & Startup Manager (`minimalad-cleanup`, `minimalad-startup`)**: All 7 cleanup categories with handle-verified TOCTOU deletion (`FILE_SHARE_NONE`, `GetFinalPathNameByHandleW`, `FileDispositionInfo`) and 24h temp-file protection; Run/RunOnce/Startup Folders/Scheduled Tasks inspection with offline `WinVerifyTrust` + Windows Catalog signature verification and 12-byte `StartupApproved` toggling.
- **Screenshot, Annotation, Scrolling Capture & Offline OCR (`minimalad-capture`, `minimalad-ocr`)**: Fullscreen / region / DWM active window capture, full annotation suite with incremental Undo/Redo, runtime AVX2/SSE2/scalar SIMD mosaic & blur, deflate-compressed scrolling stitcher (`PNG`/`JPEG`/`BMP`/lossless A4 `PDF`, 50M-px PDF safety), and 100% offline Windows Runtime OCR (`en` / `fr` / `zh-CN`).
- **GPU-Accelerated Screen Recording (`minimalad-recording`)**: Media Foundation hardware-first H.264 (Intel QSV / NVIDIA NVENC / AMD AMF with automatic software fallback) + AAC 160 kbps + WASAPI Loopback system audio, 30 / 60 FPS, colored Click Halo and 1.8× Click Lens effects, and immediate GPU/audio teardown on stop.
- **Lightweight Developer Antivirus & Windows Service (`minimalad-antivirus`, `minimalad-service`, `minimalad-ipc`)**: Streaming 64 KB ClamAV-format engine (`.hsb` SHA-256, `.hdb` MD5, `.ndb` Aho-Corasick hex patterns, `.cvd`/`.cld`), `scan-cache.json` (`26.6×` cache speedup), trusted dev build-artifact filter, 0x5A XOR quarantine (`.madq`), native `ReadDirectoryChangesW` real-time monitor, optional on-demand official ClamAV integration, Windows Service (`MinimalADService`), SDDL-hardened Named Pipe IPC, and strictly read-only WSC compliance auditing.

---

## Real-Hardware Performance Summary (Windows 11 Pro Build 26200, i5-7400, GTX 1050)

| Metric | C# v1.0.11 | Rust Native v2.0.0 | Improvement |
| :--- | :---: | :---: | :---: |
| Windows Service Idle Private Bytes | `9.51 MB` | **`2.88 MB`** (`0.00%` CPU) | **`-69.7%`** |
| Tray + Default Taskbar Monitor Private Bytes | `31.73 – 33.75 MB` | **`5.55 MB`** (`0.00%` CPU, `13` GDI) | **`-82.5%` to `-83.6%`** |
| Total Background Resident (`Service + Tray`) | `41.24 – 43.26 MB` | **`8.43 MB`** | **`-79.6%` to `-80.5%`** |
| Main Window Open (Private Working Set / Commit) | `143.89 – 170.74 MB` | **`26.91 MB` Priv WS / `61.32 MB` Commit** | **`-57.4%` to `-64.1%`** |
| Cold / Warm Startup to Interactive | `896.6 ms` / `382 ms` | **`123.7 ms`** / **`119.5 ms` P50** | **`3.2× – 7.2×` faster** |
| EICAR Detection / Warm 200-File Scan / Dev Skip | `11.22 ms` / `37.71 ms` / `18.78 ms` | **`0.114 ms`** / **`9.51 ms`** / **`0.378 ms`** | **`4× – 98×` faster** |
| Single-EXE Size / External Runtime Needed | `2.52 MB` + ~200 MB .NET 8 | **`2.97 MB` + 0 MB runtime** | **Zero external runtimes** |

Full reports:
- [Performance Comparison](docs/PERFORMANCE_COMPARISON.md)
- [Memory Analysis](docs/MEMORY_ANALYSIS.md)
- [Stability Report](docs/STABILITY_REPORT.md)
- [Feature Parity Matrix](docs/FEATURE_PARITY.md)
- [WSC Integration Research](docs/WSC_INTEGRATION_RESEARCH.md)

---

## Installation, Portable Mode & CLI Reference

### One-Click Installation
1. Download or build `dist/MinimalAD.exe` (`2.97 MB`, no `.NET` or `WebView2` needed).
2. Double-click `MinimalAD.exe` to open the native graphical installer, choose **Install** (default `C:\Program Files\MinimalAD\`, data `C:\ProgramData\MinimalAD\`, user prefs `%LOCALAPPDATA%\MinimalAD\`) or **Portable Mode**, and approve UAC if installing the background service.
3. Existing C# v1.0.x configurations are automatically backed up and migrated safely.

> **Code Signing & SmartScreen Notice**: This open-source release is currently **not Authenticode-signed** with a commercial code-signing certificate, so Windows SmartScreen may display a warning on first run. Verify integrity with `Get-FileHash .\MinimalAD.exe` against `dist/MinimalAD.exe.sha256` before running.
> **Keep Microsoft Defender enabled**: MinimalAD never disables Microsoft Defender and never spoofs Windows Security Center (`wscsvc`). Its built-in signature set is lightweight and does not replace Microsoft Defender.

### Command-Line Options
```powershell
MinimalAD.exe                         # Run (or open native installer on first run outside Program Files)
MinimalAD.exe --portable              # Run in portable mode without installing
MinimalAD.exe --minimized             # Start minimized to tray + native taskbar monitor
MinimalAD.exe --install               # Open native graphical installer UI
MinimalAD.exe --silent                # Silent install / uninstall (combine with --install or --uninstall)
MinimalAD.exe --install-service-only  # Install/update app + MinimalADService (requires elevation)
MinimalAD.exe --no-auto-install       # Launch UI directly without prompting to install
MinimalAD.exe --show-performance      # Open Performance Flyout on startup
MinimalAD.exe --uninstall             # Uninstall app, service, autostart & ARP entry (keeps user data)
MinimalAD.exe --uninstall --purge-data # Full uninstall including C:\ProgramData\MinimalAD & %LOCALAPPDATA%\MinimalAD
MinimalAD.exe --check-service         # Print embedded service payload & SCM service status
```

### Uninstall
Uninstall cleanly from **Windows Settings → Apps → Installed apps**, or run `.\scripts\uninstall.ps1` (pass `-PurgeData` to remove data directories).

---

## Build, Test & Package from Source

Prerequisites: Windows 11 x64, Rust stable (Edition 2024, `x86_64-pc-windows-msvc`), and Visual Studio C++ Build Tools / Windows 11 SDK.

```powershell
# Build entire 17-crate workspace (release profile: opt-level=3, fat LTO, static CRT)
.\scripts\build.ps1

# Run rustfmt check, clippy -D warnings, and all 33 workspace unit tests
.\scripts\test.ps1

# Package single-EXE dist/MinimalAD.exe, SHA-256, Portable ZIP, and benchmark report
.\scripts\package.ps1

# Run real-hardware benchmark suite and generate comparison JSON
.\scripts\benchmark.ps1 -Seconds 15
.\scripts\compare-performance.ps1
```

Outputs generated in `dist/`:
- `dist/MinimalAD.exe`
- `dist/MinimalAD.exe.sha256`
- `dist/MinimalAD-portable.zip`
- `dist/benchmark-report.json`
