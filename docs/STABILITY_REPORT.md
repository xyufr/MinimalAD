# Stability of MinimalAD Rust Native

Measured on 26 December 2026 on the PC described in [PERFORMANCE_COMPARISON.md](PERFORMANCE_COMPARISON.md). Only what
was really run is listed. **No long-term test was made**: the longest scenarios lasted minutes.

## Measured

These runs used the release build before the last corrections of the interface, which did not change windows, graphics
or sampling.

| Test | Result |
|---|---|
| Main window opened and closed 300 times | No crash. Private memory 30 MB after 100 cycles, then 34–39 MB without a further trend, 36.5 MB at the end |
| Resources during these cycles | Handles 624–629, GDI objects 25, USER objects 27–28 |
| Screenshot overlay opened and closed 10 times | No crash, 22 MB private memory left |
| Recording for 10 s, at 1080p and at 3440 × 1440 | No dropped frames, less than 7 MB private memory 12 s later |
| Idle for 60 s: tray, all metrics, panel, main window, service | No growth that such a short time could show |
| Scan of `C:\` with 1,161,000 items, three times | Completed, result 72 MB |

## Automated tests

`cargo test --workspace` runs 454 tests and leaves out 3: a measurement, one that needs the installed service and one
that needs the network. All of the 454 passed. Among
them:

- **Installation**: failure at every step with rollback, declined approval, files in use, damaged settings,
  recovery after an interrupted setup.
- **Update**: wrong size, wrong hash, broken signature, downgrade, two updates at once.
- **Service**: requests that are broken or not allowed; clients that disappear; many clients at once; cancelled scans.
- **Deletion**: links, protected folders, files in use, folders exchanged during the scan.
- **Drawing**: every page of the tools in all languages and several sizes.
- **Data**: broken `config.json`, broken cache, broken signature files.

The installation tests use a replaced registry and service manager, not the real ones.

## Checked by hand

The packaged file was started as a portable copy. It created its data only in its own folder. It loaded no libraries from
outside of Windows, except for the scan interface of Microsoft Defender. All pages were looked at in three rounds, in the
three themes and languages and at 100, 125, 150, 175 and 200 % scaling. The scaling was simulated, not set in Windows.

## Not tested

| | |
|---|---|
| Idle for 30 minutes and 24 hours | Slow leaks cannot be ruled out |
| Restart of Explorer, sleep and resume, sign-out | The code handles them, but they were not triggered |
| Several monitors, real change of scaling | One monitor was available |
| Real update, rollback and removal | Only one installation over the C# version was run with administrator rights |
| Service under load for hours | |
| Scan of 5 million files | |
| Loss of the graphics driver while running | The code handles it, but it was not triggered |
| ARM64, Windows 10 | Not supported |
