# MinimalAD Rust Native — Memory, Handle & GPU Resource Analysis

This document details the real measured memory architecture of **MinimalAD Rust Native** on Windows 11 Pro x64 (`Build 26200`, `Intel Core i5-7400`, `NVIDIA GeForce GTX 1050 2 GB`) using native `PROCESS_MEMORY_COUNTERS_EX2` (`PrivateUsage`, `WorkingSetSize`, `PrivateWorkingSetSize`), `GetProcessHandleCount`, and `GetGuiResources` (`GR_GDIOBJECTS`, `GR_USEROBJECTS`).

## 1. Process Memory Breakdown by Operating Mode

| Operating Mode | Private Bytes (Commit) | Private Working Set (Physical) | Total Working Set | Threads | Handles | GDI Objects | USER Objects |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Core Telemetry Engine (`minimalad-benchmark`)** | **`1.74 MB`** | **`1.36 MB`** | `6.57 MB` | `4` | `71` | `0` | `1` |
| **Windows Service Idle (`minimalad-service.exe`)** | **`2.88 MB`** | **`2.47 MB`** | `9.20 MB` | `4` | `106` | `0` | `1` |
| **Tray + Default Taskbar Monitor (`MinimalAD.exe --minimized`)** | **`5.55 MB`** | **`4.37 MB`** | `18.04 MB` | `4` | `203` | `13` | `7` |
| **Total Background Resident (`Service + Tray/Taskbar`)** | **`8.43 MB`** | **`6.84 MB`** | `27.24 MB` | `8` | `309` | `13` | `8` |
| **Main Dashboard Window Open (`MinimalAD.exe`)** | **`61.32 MB`** | **`26.91 MB`** | `61.88 MB` | `25` | `467` | `18` | `21` |
| **Performance Flyout Open (`--minimized --show-performance`)** | **`64.21 MB`** | **`30.68 MB`** | `65.30 MB` | `27` | `581` | `16` | `24` |
| *C# v1.0.11 Reference: Service Idle* | *9.51 MB* | *N/A* | *37.02 MB* | *—* | *—* | *0* | *0* |
| *C# v1.0.11 Reference: Tray + Taskbar* | *31.73 – 33.75 MB* | *N/A* | *—* | *—* | *—* | *39* | *30* |
| *C# v1.0.11 Reference: Main UI / Flyout* | *143.89 – 170.74 MB* | *N/A* | *—* | *—* | *—* | *55* | *54* |

## 2. Where Every Megabyte Goes

### 2.1 Background Service (`2.88 MB` Private Bytes)
- Statically linked Rust binary (`1.12 MB` on disk) with zero GC heap, zero JIT compiler, zero `.NET` CLR runtime (~8–10 MB overhead eliminated immediately).
- Built-in signature database uses compact `HashMap<[u8; 32], String>` / `HashMap<[u8; 16], String>` and a single Aho-Corasick automaton (`< 200 KB`).
- Streaming 64 KB reusable scan buffer avoids reading entire files into heap memory.
- External official ClamAV (`clamscan.exe`) is invoked strictly on demand — **0 MB resident** when idle.

### 2.2 Tray + Default Taskbar Monitor (`5.55 MB` Private Bytes)
- **Zero GPU driver load in background mode**: Because `RenderSurface` (D3D11 + DXGI + Direct2D) is created strictly lazily when a window is actually shown, the tray + taskbar process never loads `d3d11.dll`, `dxgi.dll`, `d2d1.dll`, or NVIDIA's `nvwgf2umx.dll` while running minimized.
- **Persistent 32-bit DIB Section**: The native `Shell_TrayWnd` taskbar strip uses a single persistent `CreateDIBSection` buffer updated in-place via `UpdateLayeredWindow`, keeping GDI objects strictly flat at **`13`** and USER objects at **`7`** (down **66.7%** and **76.7%** from C#'s `39 GDI / 30 USER`).
- **Multi-Tier Fixed Ring Buffers**: `1s × 360`, `10s × 180`, and `60s × 1440` history tiers are stored in fixed-capacity contiguous `Vec<HistoryPoint>` ring buffers (`< 120 KB` total, zero steady-state heap growth).
- **Reusable `NtQuerySystemInformation` Buffer**: A single `Vec<u8>` buffer (512 KB initial, bounded growth) is reused across process table queries, paired with zero-allocation UTF-16 name matching (`utf16_eq_ascii_ci`).

### 2.3 Open GPU Windows (`26.91–30.68 MB` Private WS / `61.32–64.21 MB` Private Bytes)
- **Physical RAM (`Private Working Set`)**: `26.91 MB` for the full 1140×740 Fluent Dashboard and `30.68 MB` for the Performance Flyout (with Top-10 processes, per-core bars, PDH disk/CPU turbo counters, and NVML GPU telemetry).
- **Virtual Commit Delta (~33 MB)**: On discrete NVIDIA GPUs (`GTX 1050`), initializing `D3D11CreateDevice` + `DXGI_SWAP_EFFECT_FLIP_DISCARD` + `ID2D1DeviceContext` + `nvml.dll` reserves ~33 MB of virtual commit inside NVIDIA's user-mode driver (`nvwgf2umx.dll`). On integrated GPUs without `nvml.dll`, virtual commit is lower.
- **Zero-Retained-Garbage Teardown**: Closing the Main Window to tray or dismissing the Performance Flyout immediately drops `RenderSurface` (`surface = None`), drops `disk_tree = None` (freeing any scanned disk arena), and stops per-core / Top-10 process sampling — eliminating lingering GPU commit when idle.

## 3. Data-Structure Memory Engineering
- **Disk Usage Arena (`minimalad-disk`)**: Uses compact `u32` node indices (`DiskNode`) and a single contiguous UTF-8 string pool (`Vec<u8>`) instead of per-file heap `String` / `Rc` objects, cutting per-node memory by ~60% vs object graphs while enabling instant arena drop (`disk_tree = None`).
- **Scrolling Screenshot Tile Storage (`minimalad-capture`)**: Completed slices are deflate-compressed immediately into bounded chunks (`ScrollStitcher`) rather than holding giant contiguous uncompressed RGBA buffers, with the original 50M-pixel PDF safety threshold preserved.
- **No Fake Working-Set Trimming**: MinimalAD never calls `SetProcessWorkingSetSize(-1, -1)` or `EmptyWorkingSet` to artificially deflate Working Set numbers.
