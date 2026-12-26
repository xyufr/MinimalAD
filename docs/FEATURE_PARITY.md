# MinimalAD Rust Native — Feature Parity & Migration Acceptance Matrix

This matrix audits every feature from the original C# + .NET 8 + WPF MinimalAD codebase (`main` branch, v1.0.11) against **MinimalAD Rust Native** (`rust-native` branch, v2.0.0) across all 17 Cargo Workspace crates.

## 1. Core Architecture, Localization & Themes

| Feature | C# v1.0.11 (`main`) | Rust Native v2.0.0 (`rust-native`) | Crate / Module | Status |
| :--- | :--- | :--- | :--- | :--- |
| Native Windows 11 x64 Runtime | .NET 8 Desktop Runtime + WPF | Pure Rust Edition 2024 + Win32 + D3D11/DXGI/Direct2D/DirectWrite (static CRT, 0 external runtimes) | Workspace (17 crates) | **Migrated & Upgraded** |
| Single-EXE One-Click Distribution | `MinimalAD.exe` (extracts service/setup; requires .NET 8) | Single `MinimalAD.exe` embedding `MinimalAD.Service.exe` + icons + locales + themes | `minimalad-ui`, `minimalad-installer` | **Migrated & Upgraded** |
| Languages (`en-US`, `fr-FR`, `zh-CN`) | 540 XAML keys across 3 languages | All 540 original keys + 33 Rust Native UI keys (**573 keys**, 100% parity unit-tested) | `minimalad-core/src/i18n.rs`, `assets/localization/` | **Verified (Unit Test)** |
| Themes (`Light`, `Sunny`, `Dark`) | 51 XAML brush/color tokens, live switch | All 51 exact design tokens preserved + DWM Mica / Immersive Dark Mode / instant live switch | `minimalad-core/src/theme.rs`, `minimalad-win32/src/dwm.rs` | **Verified (Screenshots)** |
| C# `config.json` & HKCU Compatibility | `%LOCALAPPDATA%\MinimalAD\config.json` & `C:\ProgramData\MinimalAD\config.json` | 100% serde-compatible `MinimalAdConfig` (`PascalCase` JSON) + automatic timestamped backup & rollback | `minimalad-core/src/config.rs`, `minimalad-installer` | **Verified (Unit Test)** |
| GPU-Accelerated Direct2D Engine | WPF software/DirectX retained tree | Direct3D 11 + DXGI `FLIP_DISCARD` + Direct2D 1.1 + DirectWrite + WARP fallback + device-lost recovery | `minimalad-renderer` | **Verified (Screenshots)** |
| Event-Driven Rendering & Dirty Rects | WPF compositor | Event-driven `InvalidateRect` + dirty-rect present + pause when hidden + `trim_gpu_memory()` | `minimalad-renderer`, `minimalad-ui` | **Implemented** |
| Custom Vector Icons (No Emoji UI) | Segoe Fluent / XAML geometry | 25 crisp Direct2D geometric path vector icons | `minimalad-renderer/src/icons.rs` | **Verified (Screenshots)** |
| High-DPI (100%–200%), High Contrast, Reduced Motion | Per-Monitor V2 DPI | `PerMonitorV2` DPI, `SPI_GETHIGHCONTRAST`, `SPI_GETCLIENTAREAANIMATION`, 150% DPI screenshot verified | `minimalad-win32`, `minimalad-ui` | **Verified (Screenshots)** |

## 2. Taskbar Performance Monitor, Flyout & Developer Overlay

| Feature | C# v1.0.11 | Rust Native v2.0.0 | Crate / Module | Status |
| :--- | :--- | :--- | :--- | :--- |
| CPU Total, Frequency, Per-Core, Temp | `GetSystemTimes`, `CallNtPowerInformation(11)`, `NtQuerySystemInformation(8)` | Native Rust Win32 bindings to identical low-overhead APIs; unavailable sensors honestly report `N/A` | `minimalad-performance/src/collector.rs` | **Verified (Live API)** |
| RAM, GPU (PDH/DXGI/NVML), SSD (PDH/IOCTL), Network (`GetIfTable2`) | Lazy-loaded PDH/DXGI/NVML + `GetIfTable2` | Lazy-loaded PDH/DXGI + dynamic `nvml.dll` + `GetIfTable2` + Storage IOCTL temp | `minimalad-performance/src/collector.rs` | **Verified (Live API)** |
| Microsoft Defender (`MsMpEng.exe`) AM-PPL Telemetry | `NtQuerySystemInformation(5)` + Registry status | `NtQuerySystemInformation(5)` (zero elevation needed) + Registry RTP/Mode + Defender 24h stats | `minimalad-performance/src/collector.rs` | **Verified (Live API)** |
| Defender High-CPU Spike Tracker & Dev Correlation | JSONL log + dev process correlation | `defender-spikes.jsonl` + exact `cl.exe`/`link.exe`/MSVC/Cargo/devenv correlation | `minimalad-performance/src/defender_spikes.rs` | **Verified (Unit Test)** |
| 3-Tier Fixed Ring Buffer History (`60s`/`5m`/`30m`/`24h`) | `1s×360`, `10s×180`, `60s×1440` + UTF-8 BOM CSV export | Zero-alloc fixed ring buffers (`1s×360`, `10s×180`, `60s×1440`) + UTF-8 BOM CSV export | `minimalad-performance/src/history.rs` | **Verified (Unit Test)** |
| Native Taskbar Monitor (`Compact` / `Standard` / `Graph`) | `SetParent(Shell_TrayWnd)` + layered DIB + Widgets avoidance | Native Win32 `Shell_TrayWnd` layered DIB (`UpdateLayeredWindow`), zero Explorer DLL injection, Widgets avoidance, multi-monitor secondary taskbars | `minimalad-performance/src/taskbar.rs` | **Verified (Screenshots)** |
| Taskbar Fallbacks & Auto-Recovery | `FloatingDocked`, `TrayOnly`, `TaskbarCreated` | `FloatingDocked` & `TrayOnly` fallbacks, `TaskbarCreated` message recovery, display/theme change listeners | `minimalad-performance/src/taskbar.rs` | **Implemented** |
| Performance Flyout (macOS Stats style) | WPF Flyout with Top 10 CPU/Mem/Disk + history charts | Native Direct2D Flyout with per-core bars, Top 10 CPU/Mem/Disk, Defender panel, `60s/5m/30m/24h` curves, Pin toggle; stops process sampling & trims GPU on close | `minimalad-ui/src/views.rs`, `app.rs` | **Verified (Screenshots)** |
| **NEW: Developer Performance Overlay (Self-Monitor)** | Not present in C# | Off-by-default floating HUD displaying Process CPU%, Private Bytes, Working Set, Private WS, Peak Memory, Threads, Handles, GDI/USER Objects, FPS, Frame/Render/Sample Time, Disk I/O, Startup Time, IPC Latency, Active Workers + CSV/JSON export | `minimalad-performance`, `minimalad-ui` | **Verified (Screenshots)** |

## 3. Antivirus Engine, Windows Service, Quarantine & WSC Compliance

| Feature | C# v1.0.11 | Rust Native v2.0.0 | Crate / Module | Status |
| :--- | :--- | :--- | :--- | :--- |
| Built-in ClamAV-Format Signature Engine | `.hsb` (SHA-256), `.hdb` (MD5), `.ndb` (hex patterns), `.cvd`/`.cld` | Streaming 64 KB buffer SHA-256/MD5 + Aho-Corasick multi-pattern `.ndb` matcher + `.cvd`/`.cld` tar/gzip parser | `minimalad-antivirus/src/signatures.rs`, `engine.rs` | **Verified (EICAR Test)** |
| Scan Cache & Dev Build Artifact Filter | `scan-cache.json` + trusted dev directories (`obj/`, `bin/`, `target/`, `node_modules/`) | Compatible `scan-cache.json` + identical trusted dev-directory skip policy (never skips `Downloads`) | `minimalad-antivirus/src/cache.rs`, `dev_filter.rs` | **Verified (Unit & Bench)** |
| Quarantine Manager | 0x5A XOR `.madq` + `.meta.json` restore/delete | Exact 0x5A XOR `.madq` + `.meta.json` format (C# quarantine compatible) | `minimalad-antivirus/src/quarantine.rs` | **Verified (Unit Test)** |
| Real-Time File System Monitor | `FileSystemWatcher` + bounded `Channel` + debounce | Native `ReadDirectoryChangesW` + bounded `crossbeam-channel` + per-path debounce | `minimalad-antivirus/src/realtime.rs` | **Implemented** |
| Optional External Official ClamAV Integration | On-demand `clamscan.exe` / `freshclam.exe` | On-demand `ClamAvExternalEngine` (zero resident memory when idle) | `minimalad-antivirus/src/engine.rs` | **Implemented** |
| Windows Service & Named Pipe IPC | `MinimalADService` + `\\.\pipe\MinimalAD.Service.Ipc.v1` | Native `windows-service` binary `minimalad-service` + SDDL DACL `D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)`, 4 MB max frame, latency stats | `minimalad-service`, `minimalad-ipc` | **Verified (Unit Test)** |
| Read-Only WSC Compliance Audit & Defender Safety | Never disables Defender, never spoofs WSC, honest MVI/ELAM/AM-PPL reporting | Identical strict compliance: read-only WSC inspector, never disables Defender, never expands default exclusions | `minimalad-antivirus/src/wsc.rs` | **Implemented** |
| Service-Independent UI Operation | UI/Perf/Screenshot work without service installed | Full decoupling: monitoring, disk, cleanup, startup, screenshot, OCR, and recording run without service | `minimalad-ui` | **Verified (Live Run)** |

## 4. Disk Usage Analyzer, System Cleanup & Startup Manager

| Feature | C# v1.0.11 | Rust Native v2.0.0 | Crate / Module | Status |
| :--- | :--- | :--- | :--- | :--- |
| High-Speed Directory Scanner | Parallel Win32 scan + NTFS allocated size + hard-link dedup + reparse guard | Compact `u32` Arena + string pool + `FileIdBothDirectoryInfo` + `GetCompressedFileSizeW` + `IO_REPARSE_TAG_NAME_SURROGATE` + OneDrive placeholder safety + adaptive SSD/HDD/Network concurrency + Pause/Cancel | `minimalad-disk/src/store.rs`, `reader.rs`, `scanner.rs` | **Verified (Unit & Bench)** |
| **NEW: Interactive Squarified Treemap** | Folder tree + list only | Full interactive Squarified Treemap visualization + folder tree + Top-K Large Files + File Types | `minimalad-disk/src/treemap.rs`, `minimalad-ui` | **Verified (Screenshots)** |
| Protected Path Safe Deletion & Recycle Bin | System path guardrails + Recycle Bin | Protected path blocklist (`C:\Windows`, `Program Files`, etc.) + Recycle Bin + safe link-ignoring deletion | `minimalad-disk/src/deletion.rs` | **Verified (Unit Test)** |
| System Cleanup (7 Categories + TOCTOU Safety) | Temp, Thumbnails, Crash Dumps, Windows Update Cache, Recycle Bin, Preview & Confirm | All 7 categories + handle-verified TOCTOU deletion (`share=0`, `GetFinalPathNameByHandleW`, `FileDispositionInfo`), 24h/7d rules, `KeepTogether`, `Low` & reboot-pending checks | `minimalad-cleanup` | **Verified (Unit Test)** |
| Startup Manager & Digital Signatures | Run/RunOnce (64/32), Startup Folders, Scheduled Tasks, `WinVerifyTrust`, `StartupApproved` | Identical sources + offline `WinVerifyTrust` & Windows Catalog loop (`cmd.exe` verified PASS) + 12-byte `StartupApproved` toggle | `minimalad-startup` | **Verified (Unit Test)** |

## 5. Screenshot, Scrolling Capture, Local OCR & GPU Screen Recording

| Feature | C# v1.0.11 | Rust Native v2.0.0 | Crate / Module | Status |
| :--- | :--- | :--- | :--- | :--- |
| Fullscreen / Region / Active Window Capture | Physical pixel capture + DWM extended bounds | Physical pixel capture + DWM extended frame bounds + PNG / JPEG / BMP / PDF export + Clipboard | `minimalad-capture/src/capture.rs` | **Verified (Unit Test)** |
| Annotation Tools & Incremental Undo/Redo | Rect, Ellipse, Arrow, Brush, Highlighter, Mosaic, Blur, Solid/Blackout, Text, Eraser, Color Picker, Pin | Full tool suite + incremental `UndoHistory` + runtime AVX2/SSE2/scalar SIMD mosaic/blur/SAD ops | `minimalad-capture/src/annotations.rs`, `simd_ops.rs` | **Verified (Unit & Bench)** |
| Scrolling Screenshot Engine | Auto/Manual scroll, overlap match, fixed header/footer crop, deflate-compressed tile parts, 50M-px PDF cap | SIMD SAD overlap stitcher + deflate-compressed slice storage + lossless FlateDecode + PNG Up predictor A4 PDF export + 50M-px safety limit | `minimalad-capture/src/scroll.rs`, `pdf.rs` | **Verified (Unit Test)** |
| Offline Local OCR (WinRT) | `Windows.Media.Ocr.OcrEngine`, en/fr/zh-CN, 3x upscale + border | Native `windows::Media::Ocr::OcrEngine` (100% offline, lazy init, 3x upscale + 40px border, CJK whitespace cleanup) | `minimalad-ocr` | **Verified (Unit Test)** |
| GPU-Accelerated Screen Recording (MP4) | Media Foundation H.264/AAC + WASAPI Loopback + Click Halo & 1.8x Click Lens | Media Foundation hardware-first H.264 (QSV/NVENC/AMF with software fallback) + AAC 160 kbps + WASAPI Loopback + 30/60 FPS + Click Halo & 1.8x Lens + full GPU/audio resource teardown | `minimalad-recording` | **Verified (Unit Test)** |

## 6. Installer, Portable Mode & Auto-Updater

| Feature | C# v1.0.11 | Rust Native v2.0.0 | Crate / Module | Status |
| :--- | :--- | :--- | :--- | :--- |
| Graphical One-Click Installer & Portable Mode | WPF installer + `--portable`, `--silent`, `--uninstall` | Native Direct2D Installer UI + full CLI flags (`--portable`, `--minimized`, `--install`, `--silent`, `--install-service-only`, `--no-auto-install`, `--uninstall`, `--purge-data`, `--update`, `--wait-pid`, `--check-service`) | `minimalad-installer`, `minimalad-ui` | **Verified (Unit & UI)** |
| UAC Elevation, SCM Registration, ARP Uninstall & Rollback | PowerShell / Setup exe | Native `ShellExecuteW("runas")`, SCM service registration, HKLM ARP uninstall registration, rollback on failure | `minimalad-installer`, `minimalad-win32` | **Verified (Unit Test)** |
| GitHub Releases Auto-Updater | GitHub Releases API + SHA-256 + anti-downgrade | Native WinHTTP Releases check, 4-part anti-downgrade comparison, trusted host validation, locked-file SHA-256 verification, update mutex, honest Authenticode status | `minimalad-update` | **Verified (Unit Test)** |
