# Performance: C# and Rust Native

Measured on 26 December 2026. Every number here was measured; nothing is estimated. What was not measured is listed at
the end. The data is in [`benchmarks/results`](../benchmarks/results), the format in
[`benchmarks/README.md`](../benchmarks/README.md), and memory is discussed in [MEMORY_ANALYSIS.md](MEMORY_ANALYSIS.md).

## Setup

- Intel Core i5-7400 (4 cores), 24 GB RAM, GeForce GTX 1050 and HD Graphics 630, SSD, one screen of 3440 × 1440 at
  125 % and 50 Hz, Windows 11 Pro 25H2, power plan "High performance", nothing else in use.
- **C#**: version 1.0.11 from `main`, framework-dependent on .NET 8. Two things were changed, so that the installed
  copy and its settings stay out of the test: the data folder can be set, and the pipe has another name.
- **Rust**: version 2.0.0, optimization level 3, fat LTO, one codegen unit.
- Both are observed from outside by the same tool. Idle scenarios last 60 seconds after 25 seconds of warm-up, with
  one run per version. No working set is trimmed. Times are medians, everything else is an average.

The Rust numbers are from the build of commit `f5d809a`. Later commits corrected the interface and did not change
drawing, sampling or engines, so the measurements were not repeated.

## Targets

| Target | Rust | C# | Reached |
|---|---:|---:|---|
| Service idle ≤ 5 MB private | 2.85 MB | 11.34 MB | yes |
| Service idle CPU about 0 | 0 ms in 60 s | 0 ms in 60 s | yes |
| Tray and default taskbar strip ≤ 12 MB | 9.65 MB | 44.99 MB | yes |
| Everything in the background ≤ 20 MB | 12.5 MB | 56.3 MB | yes |
| Performance panel ≤ 40 MB | 27.7 MB | 78.3 MB | yes |
| Main window ≤ 60 MB | **64.0 MB** | 95.9 MB | **no** |
| Monitoring ≤ 0.05 % CPU | **0.078 %** | 0.156 % | **no** |
| Warm start ≤ 150 ms | **293 ms** | 1192 ms | **no** |
| Cold start ≤ 300 ms | not measured | not measured | open |
| Resident memory 50–70 % lower | 78 % lower in the tray, 33 % with the main window open | | in the background |
| Disk scan 1.5–2 × as fast | **about 1 ×** | | **no** |
| Image processing 1.5–3 × as fast | 1.4–2.8 × | | partly |
| Installer ≤ 10 MB | 5.46 MB, portable ZIP 2.68 MB | 2.53 MB and .NET 8 | yes |

## Start and windows

| Median | C# | Rust |
|---|---:|---:|
| Warm start, window visible (15 runs) | 1192 ms | 293 ms |
| Warm start, content drawn | 1348 ms | 411 ms |
| Main window from the tray, first time, content drawn | 214 ms | 325 ms |
| Main window from the tray, 100 times, content drawn | **64 ms** | 180 ms |
| Screenshot overlay with F1, first time, content drawn | 317 ms | 280 ms |
| Screenshot overlay with F1, 10 times, content drawn | **165 ms** | 200 ms |

**The Rust version reopens windows more slowly than the C# version.** C# keeps the closed main window in memory and
only shows it again. Rust releases the window and the graphics device, and has to create them again. That is the price
of 31 MB instead of 88 MB after closing.

## Idle, 60 seconds

| Private memory / CPU | C# | Rust |
|---|---:|---:|
| Tray and default strip | 45.0 MB / 0.156 % | 9.7 MB / 0.078 % |
| All seven metrics | 62.6 MB / 0.345 % | 16.7 MB / 0.085 % |
| Performance panel open | 78.3 MB / 1.068 % | 27.7 MB / 0.247 % |
| Main window open | 95.9 MB / 0.853 % | 64.0 MB / 0.651 % |
| Service | 11.3 MB / 0 % | 2.9 MB / 0 % |

Windows counts CPU time in steps of 15.6 ms. 0.078 % are only twelve such steps in a minute, so the small CPU values
are coarse.

## Engines

These were measured with small programs around the engines of each version, not through the user interface. Imaging and
recording were measured with a build from earlier the same day; their code did not change afterwards.

| | C# | Rust |
|---|---:|---:|
| Capture 3440 × 1440 / 1920 × 1080 | 60 / 40 ms | 60 / 40 ms |
| Text recognition, 1080p, same 4408 characters | 712 ms | 422 ms |
| Joining 41 pictures of a scrolling screenshot | 403 ms | 219 ms |
| The same without any overlap | 47.7 ms | 33.6 ms |
| PDF of the result | 426 ms | 154 ms |
| Signature scan, 96 MB in 389 files | 142 MB/s | 179 MB/s |
| Recording 1080p, 30 FPS: CPU / peak memory | 14.9 % / 132 MB | 1.9 % / 112 MB |
| Recording 3440 × 1440, 30 FPS: CPU / peak memory | 28.0 % / 212 MB | 1.5 % / 163 MB |

Each recording lasted ten seconds. The Rust version dropped no frames. Capture waits for the screen, whose refresh
rate sets the limit for both versions.

### Disk scan

| | C# | Rust |
|---|---:|---:|
| `C:\Windows`, 285,000 items | 11.4–11.6 s, 35 s CPU | 11.3–13.6 s, 26 s CPU |
| `C:\`, 1,161,000 items | 18.6–20.0 s | about 15 s, first run 20 s |

File and folder counts and sizes agree; the allocated size of `C:\Windows` differs by 2.3 MB
(less than 0.01 %), for a reason that was not investigated. The two versions scanned `C:\` at different times of the evening, so take that row as a rough
indication. Speeds on `C:\Program Files` (96,000 items) were about equal, but another test was still running, so they
are not part of the comparison.

## Compiler settings

| Optimization level | 3 | s | z |
|---|---:|---:|---:|
| MinimalAD.exe | 5.71 MB | 4.31 MB | 3.80 MB |
| Service | 1.22 MB | 0.97 MB | 0.90 MB |
| Warm start, two series of 8 | 397–405 ms | 404–405 ms | 397–408 ms |
| Joining 41 pictures | 219 ms | 291 ms | 291 ms |
| Gaussian blur | 89 ms | 112 ms | 123 ms |
| Pixelate | 2.2 ms | 3.2 ms | 3.2 ms |

Megabytes in this table are millions of bytes. The start times are from before the last optimization of the start.
**Level 3 stays**: size has no effect on the start, and imaging is 25–65 % slower with the others. No special processor
is required.

## What was improved because of these measurements

| | Before | After |
|---|---:|---:|
| Warm start, window visible | 404 ms | 293 ms |
| Performance panel, private memory | 63 MB | 28 MB |
| Signature scan | 87 MB/s | 179 MB/s |
| Scan of `C:\Windows`, CPU time | 35 s | 26 s |

- The graphics device is created on a second thread while the settings load.
- The performance panel is drawn by the CPU. It changes once a second and looks the same as before.
- Hashes come from Windows, and small signature sets use a vector search.
- Files with several names (hard links) are opened once instead of once per name.

## Why targets were missed

- **Warm start.** Loading the graphics driver took 155 ms of the traced start, more than the whole target. It runs in
  parallel now, but the window still has to wait for it.
- **Main window.** Most of the private memory comes with the graphics driver: without a graphics device the panel uses
  28 MB instead of 63 MB. Drawing the main window by the CPU would make scrolling slower, so it was not done.
- **Monitoring CPU.** It is half of the C# version. The values must be read from Windows once a second, and one
  minute is too short to measure 0.05 % precisely.
- **Disk scan.** 97 % of the CPU time is spent inside Windows. Much higher speed needs direct access to the file table,
  which requires administrator rights.

## Not measured

- Cold start after a restart of Windows.
- Idle for 30 minutes and 24 hours, and stability for 24 hours. There is no statement about slow leaks over such times.
- Scan of 5 million files.
- A real 4K screen; 3440 × 1440 was the largest one available. Recording at 3840 × 2160.
- Restart of Explorer, sleep and resume, several monitors, change of scaling, change of theme.
- Installation, upgrade and removal, which need administrator rights.
- Frame rate and frame times (P50, P95, P99) of the user interface.
