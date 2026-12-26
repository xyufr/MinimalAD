# Benchmarks

`minimalad-benchmark.exe` measures a MinimalAD.exe from outside, with the same Windows functions for the C# and the
native version. The scripts use it:

```powershell
.\scripts\build.ps1
.\scripts\benchmark.ps1 -Exe <C# MinimalAD.exe> -Label csharp-baseline
.\scripts\benchmark.ps1                                    # results\rust-native-claude.json
.\scripts\compare-performance.ps1                          # results\comparison.json and comparison.md
```

Run `minimalad-benchmark help` for the single commands.

## Fair measurements

- Measure both versions on the same PC, one after the other, with nothing else running. `compare` says when the
  hardware, screens, power plan or Windows version differ.
- The tool starts the program in a job. Child processes count, and all of them are closed at the end. It never closes
  anything that it did not start.
- `--test-instance --no-auto-install` is added to the arguments, unless `--raw-args` is given.
- `open-close` and `overlay` operate the program like a user: the first sends a double click to its tray icon, the
  second presses F1 and Escape. Do not touch the keyboard meanwhile. F1 must not belong to another running program.
- To see when a window has content, the tool reads two columns of pixels inside it. They are compared and forgotten.
- `--data <folder>` starts the program with a copy of a prepared data folder, for example with other settings.
- The native version gets an empty data folder (`MINIMALAD_DATA_DIR`). The released C# version ignores that variable:
  it reads the real settings and talks to the installed service. `docs/PERFORMANCE_COMPARISON.md` says how the C#
  version was built for the results in this folder.
- The Windows service is a separate process and not part of these numbers. Measure it with `process --pid <id>` from
  an elevated prompt.
- The first start after a restart of Windows is slower than the others. `first` in the statistics shows it.

## Report format, version 1

| Field | Content |
|---|---|
| `schema` | `1`. Changes when a field changes its meaning. |
| `tool` | Name and version of the tool. |
| `label` | Name of the measured version, for example `csharp-baseline`. |
| `captured_utc` | Start of the report, ISO 8601. |
| `machine` | `windows`, `cpu`, `logical_cores`, `memory_bytes`, `gpus[]`, `screens[]`, `power_plan`, `on_battery`. |
| `program` | `file` (name only), `version`, `bytes`. |
| `scenarios` | Object with one entry per scenario. |

A scenario:

| Field | Content |
|---|---|
| `kind` | `process`, `startup` or `cycles`. |
| `captured_utc`, `arguments` | End of the measurement, and the command line of the program. |
| `seconds`, `warmup_seconds` | `process` only. |
| `runs` | `startup` and `cycles`. |
| `metrics` | Object with statistics per metric. |
| `samples` | `process` only: the single measurements, `seconds` after the warm-up. |

Statistics have `count`, `first`, `last`, `min`, `average`, `p50`, `p95`, `p99` and `max`. Percentiles are values that
really occurred. A metric that Windows does not offer is missing, and is never reported as zero.

| Metric | Meaning |
|---|---|
| `window_visible_ms` | From the start of the process until a window of at least 100 × 100 pixels is visible. |
| `window_painted_ms` | From the start of the process until the window shows more than one plain color. |
| `open_ms`, `painted_ms` | `cycles` only: from the click or key until the window is visible, and until it has content. |
| `input_idle_ms` | From the start of the process until it waits for input for the first time. |
| `private_bytes` | Memory that belongs to the program alone, in RAM or in the page file. |
| `working_set_bytes` | Memory in RAM, with shared parts. |
| `private_working_set_bytes` | Memory in RAM without shared parts, as in Task Manager. Since Windows 11 22H2. |
| `peak_private_bytes`, `peak_working_set_bytes` | Highest values since the start of the program, with warm-up. |
| `cpu_percent` | Share of the whole CPU, all cores together, per interval. |
| `cpu_time_ms` | CPU time during the measurement. |
| `gpu_percent` | Busiest GPU engine. |
| `gpu_dedicated_bytes`, `gpu_shared_bytes` | GPU memory. |
| `threads`, `handles`, `gdi_objects`, `user_objects`, `processes` | Counts. |
| `io_read_bytes`, `io_write_bytes` | File, network and device traffic during the measurement. |

CPU time is counted in steps of up to 15.6 ms. For a program that is nearly idle use 60 seconds or more, and prefer
`cpu_time_ms` or the average to single samples.

## Comparison format

`compare` writes `a` and `b` (label, version, size), `machine_differences`, `not_compared` and `rows`. A row has
`scenario`, `metric`, `statistic` (`average` for `process`, otherwise `p50`), the values `a` and `b`, their 95th
percentiles, and `change_percent`. Lower is better everywhere, so a negative change means that B is better.
