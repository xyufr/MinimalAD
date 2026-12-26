# Features: C# 1.0.11 and Rust Native 2.0.0

Checked on 26 December 2026 by reading the C# code page by page and comparing it with the Rust code. **No feature is
missing.** All 548 texts of the C# version exist in English, French and Chinese.

The column "Checked" says how:

- **T**: automated tests of the Rust version
- **S**: looked at in the running program or its test windows, see the [pictures](images/rust-native-claude)
- **C**: compared by reading the code only

## Features

| Area | Rust version | Checked |
|---|---|---|
| **Shell** | Tray menu, single instance, `--minimized`, close to tray, three themes, three languages | S C |
| **Overview** | Defender card with 5 % limit, development exclusions and restore; live values, 60 s chart, quick actions, recent events | S C |
| **Performance** | CPU, RAM, GPU, SSD, network, Defender and own use; history up to 24 h; CSV | T S |
| | Taskbar strip in three styles and three places, secondary taskbars, dragging, menu | T S |
| | Detail panel with cores, temperatures, top 10 processes, pin | S C |
| | Defender alerts with the development tools that ran, log | T C |
| **Antivirus** | Hash and pattern signatures, `.cvd`/`.cld`, scan cache, development filter, ClamAV on demand | T S |
| | Real-time protection, quarantine, signature feeds, import, scheduled update | T S |
| | Read-only audit of Windows Security Center | T S |
| **Service** | All 14 requests of the pipe, work without the service | T |
| **Disk usage** | Tree, large files, file types, search, recycle bin and permanent deletion, protected folders | T S |
| **Cleanup** | All categories, limits of age, files in use, administrator helper | T S |
| **Startup** | Registry, folders, tasks, signature, notes, switching, scan | T S |
| **Screenshot** | All tools, undo, color picker, pin, save, copy, text recognition | T S |
| | Scrolling with continuation, PNG, JPEG, BMP and PDF | T S |
| **Recording** | Area or monitor, pause, cancel, PC sound, pointer effects, MP4 | T S |
| **Update** | Daily check, notification, download, SHA-256, restart | T S |
| **Installation** | One file, service, start with Windows, uninstall, kept settings | T S; installed once over the C# version |
| **Tools** | `audit`, `eicar-test`, benchmarks, now in `minimalad-benchmark` | T S |

## New

- Pages for settings, screenshots and recording; a setup window with a choice of folder, service and start.
- Disk usage: map of the space, pause. Startup: search, menu for a row, copy command.
- Recording with 60 frames per second and by the graphics card.
- Portable copy, rollback of a failed installation or update, check of the signature, no older version over a newer one.
- Developer overlay with the program's own memory, CPU, handles and frame times. It is off at every start.
- Real-time protection stays with administrators: a standard account can no longer turn it off. Language and monitor
  settings can still be changed by everyone.
- Sampling also pauses while the PC is locked.

## Different on purpose

| Area | C# | Rust | Reason |
|---|---|---|---|
| Closing the main window | Kept in memory | Released; opening takes about 0.1 s longer | Memory |
| Screenshot and Record in the title bar | Buttons | Pages, tray menu, shortcuts | Space for small windows |
| Language and theme in the title bar | Icons | Settings page | Fewer controls in the title bar |
| State of real-time protection in the title bar | Badge | Overview, settings page, tray icon | Fewer controls in the title bar |
| Update button | Title bar | Settings page | Fewer controls in the title bar |
| Opening the clean-up and startup pages | Scans at once | Scans after **Start scan** | The user decides when to scan |
| GPU use | Sum of all engines | The busiest engine | Same as Task Manager |
| CPU temperature | WMI | Windows counters; N/A until the value moves | Some boards report a constant |
| ClamAV in a folder that users can change | Used | Not used by the service or an elevated window | Otherwise a user could make the service run any program |
| Signature feeds with `http://` | Accepted | Refused, with a message | Could be changed on the way |
| Defender exclusion of a whole drive | Possible | Refused | Too wide |
| Real-time protection of network folders | Tried | Left out; at most 63 folders | Service has no rights there |
| Files that belong to Windows | Could be quarantined | Never | Safety |
| Restoring from quarantine | With the rights of the service | With the rights of the user | A user must not write into protected folders |
| Saving settings while the service does not answer | Written past it | Reports an error | No double changes |
| Uninstalling without `--purge-data` | Deleted theme and shortcuts | Keeps them | Same as the other settings |
| Pinned picture | Any zoom | At most 24 million pixels | Memory |

## Small differences that remain

- A row of large files has its actions in the details and in the menu, no longer as buttons.
- The clean-up page shows folders after **Show folders**. Some texts cannot be selected with the mouse.
- "Scan this file" on the startup page reports in the status line only.
- The page says "Not installed" when ClamAV was found in a folder that is not safe to use. The reason is not shown.
- With a stopped service, a normal window can neither show the quarantine nor update the signatures, because only
  administrators may open these folders.
- A drive exclusion that the C# version added to Defender is not removed by **Restore Defender defaults**.
- `config.json` edited by hand needs the exact spelling of names such as `Compact`. Otherwise defaults are used, and the
  file is kept as `config.json.broken`.
- The pin of the detail panel is forgotten when the panel closes.
- `scripts\install.ps1` has no option to unpack ClamAV. Choose its folder on the antivirus page instead.
- The developer overlay counts frames of the main window and the detail panel only.

## Found and corrected during this check

- Saving a monitor setting could turn off the start with Windows when `config.json` and the registry disagreed.
- F5 did nothing on the clean-up and startup pages.
- A finished disk scan was not taken over while another page was open, so an update said that MinimalAD was busy.
- The result of a second file scan could go to the wrong page.
- Copying a scrolling screenshot closed the window before it could also be saved.
- Two installations could run at once.
- With an installed program, the switch for the start with Windows showed "off", and turning it on started MinimalAD
  twice. The C# version has the same fault.
- An installation ended the service that it had just started. Windows started it again after five seconds.
- The detail panel said "loading" forever with the monitor turned off.

## Requirements not reached

Start time, memory of the main window, monitoring CPU and speed of disk scans are behind the targets; see
[PERFORMANCE_COMPARISON.md](PERFORMANCE_COMPARISON.md). There is no code signature. Tests that are still open are listed
in [STABILITY_REPORT.md](STABILITY_REPORT.md).
