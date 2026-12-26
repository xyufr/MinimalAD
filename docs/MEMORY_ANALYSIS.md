# Memory analysis

Measured on 26 December 2026; setup and limits are in [PERFORMANCE_COMPARISON.md](PERFORMANCE_COMPARISON.md).
"Private" is memory that belongs to the program alone, in RAM or in the page file. "Private in RAM" is the value that
Task Manager shows. Neither version trims its working set.

| Average of 60 s | C# private | Rust private | C# private in RAM | Rust private in RAM |
|---|---:|---:|---:|---:|
| Tray and default strip | 45.0 MB | 9.7 MB | 30.5 MB | 7.1 MB |
| All seven metrics | 62.6 MB | 16.7 MB | 47.9 MB | 13.2 MB |
| Performance panel | 78.3 MB | 27.7 MB | 60.0 MB | 22.0 MB |
| Main window | 95.9 MB | 64.0 MB | 62.2 MB | 26.3 MB |
| Service | 11.3 MB | 2.9 MB | 8.2 MB | 2.0 MB |

| Average of 60 s | C# handles / GDI / USER / threads | Rust handles / GDI / USER / threads |
|---|---:|---:|
| Tray and default strip | 779 / 37 / 34 / 25 | 485 / 19 / 17 / 13 |
| Main window | 1012 / 48 / 49 / 27 | 794 / 25 / 27 / 23 |

## Graphics

Loading a graphics device costs the Rust version about 35 MB of private memory, most of it from the driver.

- Taskbar strip, performance panel and overlay are drawn by the CPU and never load the device.
- The main window and the screenshot overlay use the device: 20 MB of graphics memory, where C#, which draws in
  software, needs 1 MB. It is released with the last window that uses it.
- After ten screenshots, 22 MB of private memory remain in the Rust version and 157 MB in the C# version.
- Twelve seconds after a recording the Rust version is back at less than 7 MB, the C# version at about 50 MB after five
  seconds.

## Leaks

The main window was opened from the tray and closed again.

| Cycles | C# private / handles | Rust private / handles |
|---:|---:|---:|
| 0 | 43.0 MB / 628 | 8.4 MB / 354 |
| 10 | 91.9 MB / 1016 | 27.8 MB / 656 |
| 50 | 91.7 MB / 1002 | 29.6 MB / 623 |
| 100 | 87.4 MB / 1007 | 33.3 MB / 625 |

A second series of 300 cycles with the Rust version checked the small rise: 30 MB after 100 cycles, between 34 and 39 MB
from cycle 110 to 300 without a further trend, 36.5 MB at the end. Handles stayed at 624–629, GDI objects at 25 and USER
objects at 27–28. This shows no leak in opening and closing. It says nothing about running for days, which was not
tested.

## Disk scan

The result of a scan of `C:\` with 1,161,000 items takes 72 MB in the Rust version. The managed heap of the C# version
holds 104 MB, and the process peaked at 298 MB during three scans.
