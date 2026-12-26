# MinimalAD Rust Native — Stability, Reliability & Safety Verification Report

## 1. Automated Verification Summary

| Verification Suite | Scope | Status | Evidence |
| :--- | :--- | :---: | :--- |
| **Formatting (`cargo fmt --all -- --check`)** | All 17 Rust workspace crates | **PASS** | 0 formatting diffs |
| **Static Analysis (`cargo clippy --workspace --all-targets -- -D warnings`)** | All 17 crates + tests + binaries | **PASS** | 0 warnings, 0 errors |
| **Unit & Integration Tests (`cargo test --workspace`)** | 33 tests covering i18n (573 keys × 3), C# config migration, ring buffers, EICAR `.hsb`/`.hdb`/`.ndb`, quarantine XOR round-trip, dev filter, IPC framing, disk arena/treemap/protected deletion, TOCTOU cleanup rules, Windows Catalog signature verification (`cmd.exe`), SIMD AVX2/SSE2/scalar parity, lossless PDF export, scroll stitcher, WinRT OCR CJK cleanup, recording format/audio timeline, updater anti-downgrade, CLI parser | **PASS (33 / 33)** | Executed on Windows 11 Pro Build 26200 |
| **20× Cold Launch/Close Stress Cycle** | `dist/MinimalAD.exe --no-auto-install --test-instance` launched to interactive `MainWindowHandle` and terminated 20 consecutive times | **PASS (20 / 20)** | Min `109.2 ms`, P50 `119.5 ms`, P95 `187.5 ms`, 0 crashes |
| **Visual UI Inspection (3 Polish Rounds)** | 17 real Direct2D + DirectWrite screenshots covering Light/Sunny/Dark, all major tabs, en/fr/zh-CN, 150% HiDPI, Flyout, Taskbar 3 modes, Installer, Dev HUD | **PASS (17 / 17)** | Saved in `docs/images/rust-native/` |
| **Embedded Single-EXE Service Verification** | `dist/MinimalAD.exe --check-service` | **PASS** | `EmbeddedServicePayload=true;ServiceInstalled=true` |
| **15s Steady-State Collector & Live Process Probes** | Service idle, Tray+Taskbar live, Main Window live, Flyout live | **PASS** | Zero crashes, 0 GDI/USER growth |

## 2. Resource Leak & Lifecycle Safeguards

1. **RAII Win32 / COM / GPU Ownership**:
   - Every native Win32 handle (`HANDLE`, `HICON`, `HBITMAP`, `HDC`, `HMODULE`, `PDH_HQUERY`, `SC_HANDLE`) and COM/DirectX interface (`ID3D11Device`, `IDXGISwapChain1`, `ID2D1DeviceContext`, `IDWriteTextFormat`) is wrapped in deterministic Rust `Drop` types — eliminating handle and GDI leaks across error paths.
   - `TaskbarMonitorHost` reuses a single persistent `CreateDIBSection` + memory `HDC` rather than allocating per-second bitmaps (`13 GDI / 7 USER` flat).
   - `RenderSurface` caches `ID2D1SolidColorBrush` and `IDWriteTextFormat` instances, handles `DXGI_ERROR_DEVICE_REMOVED` / `DXGI_ERROR_DEVICE_RESET` with automatic GPU device recreation, falls back to WARP software rendering if hardware D3D11 is unavailable, and is dropped completely when windows hide to tray.
2. **Bounded Concurrency & Memory Ceilings**:
   - `SystemMetricsCollector::prev_procs` clears automatically if short-lived PID churn exceeds 2,048 entries; `proc_buf` is capped at 16 MB.
   - `MultiTierHistoryStore` uses strictly fixed-size ring buffers (`360` + `180` + `1,440` points).
   - `RealTimeMonitor` uses a bounded `crossbeam-channel` with per-path debounce to prevent unbounded event queues during build bursts.
   - `DiskUsageScanner` adapts worker concurrency to SSD / HDD / Network volumes and supports immediate Pause/Cancel via atomic flags.
   - `Named Pipe IPC` enforces a strict 4 MB max message size and SDDL DACL `D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)`.
3. **Power, Display & Explorer Resilience**:
   - `WM_POWERBROADCAST` (`PBT_APMSUSPEND` / `PBT_APMRESUMEAUTOMATIC`) pauses non-essential telemetry timers during system sleep and resumes cleanly on wake.
   - `RegisterWindowMessage("TaskbarCreated")` triggers automatic taskbar strip re-attachment after Windows Explorer restarts, with automatic fallback to `FloatingDocked` and `TrayOnly` modes if taskbar embedding is unavailable — with **zero Explorer DLL injection**.
4. **System Safety Guardrails**:
   - **Cleanup**: Handle-verified TOCTOU deletion (`FILE_SHARE_NONE`, `GetFinalPathNameByHandleW` prefix verification, `FileDispositionInfo`), 24h temp-file retention, and strict exclusion of Documents, Downloads, browser data, registry, and developer caches.
   - **Disk Deletion**: Hardcoded protected system path blocklist (`Windows`, `Program Files`, `Program Files (x86)`, user profile root, drive roots).
   - **Windows Security Center**: Strictly read-only compliance inspection; never disables Microsoft Defender, never injects AM-PPL processes, and never spoofs WSC registration.

## 3. Unexecuted Long-Duration Soak Scenarios (Transparent Disclosure)

Because this automated engineering session runs on a live development workstation within a bounded wall-clock window, the following long-duration or disruptive host-level tests were **not** executed end-to-end here and remain scheduled for dedicated QA / Windows lab validation:
- **30-minute and 24-hour continuous soak test** (automated via `.\scripts\benchmark.ps1 -Seconds 1800` / `86400`).
- **1M / 5M file disk-scan stress benchmark** (depends on host volume population).
- **Live host reboot / sleep-resume / Explorer kill-and-restart / physical monitor hot-plug test** (not triggered destructively on the user's active desktop session).
- **Sustained 1080p / 4K 30 FPS screen recording soak test**.
