# Architecture of MinimalAD Rust Native

This branch (`rust-native-claude`) is a native Windows 11 x64 version of MinimalAD in Rust. The C# version stays
unchanged in `src/`, `tests/` and `installer/` as the reference for behaviour and measurements.

## Processes

| Process | Rights | Content |
|---|---|---|
| `MinimalAD.exe` | user | Windows, tray icon, taskbar strip, screenshots, recording, disk usage, updates |
| `MinimalAD.Service.exe` | LocalSystem | Real-time protection, scans, quarantine, signature updates |
| `MinimalAD.exe --startup-switch`, `--system-cleanup`, `--install`, `--uninstall`, `--update` | administrator, short-lived | One task after a UAC prompt, then the process ends |

The service program is embedded in `MinimalAD.exe`, so one file is enough to install. Without the service, the window
loads the scan engine itself ("standalone mode").

## Crates

| Crate | Task |
|---|---|
| `minimalad-core` | Configuration, languages, formats, paths. No Windows dependencies. |
| `minimalad-win32` | Owned handles, registry, processes, shell, user settings |
| `minimalad-renderer` | Scenes, Direct2D and DirectWrite drawing, swap chain, software fallback |
| `minimalad-toolkit` | Widgets, windows, input, themes, tables, charts, dialogs, tray, UI Automation |
| `minimalad-performance` | Sampling, history, Defender spikes |
| `minimalad-antivirus`, `-ipc`, `-service` | Engine, named pipe, Windows service |
| `minimalad-disk`, `-cleanup`, `-startup` | Disk usage, clean-up, startup programs |
| `minimalad-capture`, `-ocr`, `-recording` | Screenshots, scrolling, export, text recognition, video |
| `minimalad-update`, `-installer` | GitHub releases, installation, migration, uninstallation |
| `minimalad-view-*` | The user interface of one area each |
| `minimalad-ui` | The program: main window, overview, settings, start and end |
| `minimalad-benchmark` | Measures a MinimalAD.exe from outside, C# or Rust |

Back ends do not know the toolkit, and views do not know each other. The program connects them with callbacks.

## Drawing

- **Immediate mode.** A view describes its window once per input event and once per redraw. The result is a `Scene`, a
  list of shapes and texts.
- **Partial redraw.** The new scene is compared with the one on screen. Only the changed area is drawn and presented.
- **Events only.** There is no render loop. A window draws after input, when background work wakes it, during an
  animation, or at a time the view asked for. A hidden window draws nothing and gives up its surfaces.
- **Two targets.** Normal windows use a flip-model swap chain on Direct3D 11. Small permanent windows, such as the
  taskbar strip, are drawn by the CPU into a layered window, because a graphics device costs tens of megabytes. The
  performance panel and the developer overlay are drawn by the CPU, too.
- **Start.** The graphics device is always created on a second thread. The UI thread waits 150 ms at most: a window
  appears when the device is there. After 5 seconds without an answer, the CPU draws until the program ends.
- **Lost devices** are created again. Without a usable GPU, WARP takes over (`MINIMALAD_RENDERER=warp` forces it).
- **Taskbar strip.** A window of its own above the taskbar. It must not become a child of the taskbar or be owned by it:
  Windows would then join the input of both programs, and whenever MinimalAD is busy, the taskbar, the desktop and the
  keyboard would stop, too. Version 2.0.0 and the C# version did that.

## Threads

- The UI thread owns all windows. It never reads files, registry lists or the network.
- One sampling thread sleeps on a timer and an event. It pauses while the PC sleeps, is locked or has its display off.
- Longer work runs on its own thread and wakes the window with a `Waker`. Its result is taken over even
  when another page is open. There is no asynchronous runtime.
- One thread writes `logs\ui.log` and asks the UI thread from time to time whether it answers. The log holds the steps of
  the start, the graphics driver, crashes, and every pause of more than 2 seconds. It stays on the PC.

## Security

- The pipe only accepts local clients, checks their account, and limits request length, number and time. Requests
  that change the protection need an administrator account; language and monitor settings do not.
- Elevated helpers check their own rights and arguments, and do exactly one task.
- Libraries are loaded from System32 only (`/DEPENDENTLOADFLAG:0x800`).
- MinimalAD does not turn off Microsoft Defender, does not register as an antivirus in Windows Security, and does not
  inject code into Explorer or any other process. The taskbar strip is a separate window.
- `unsafe` is limited to calls of Windows functions. Each block says why it is sound.

## Data

| Place | Content |
|---|---|
| `C:\ProgramData\MinimalAD` | `config.json`, signatures, quarantine, scan cache, logs |
| `%LOCALAPPDATA%\MinimalAD` | Files of the user |
| `HKCU\Software\MinimalAD` | Theme, shortcuts, folders and tool choices of the user |

Names and formats are those of the C# version, so settings carry over. A portable copy keeps everything in `data` next
to the program and leaves the registry alone.

## Variables for tests

| Variable | Effect |
|---|---|
| `MINIMALAD_DATA_DIR` | Another data folder and pipe name; the registry is not used for settings |
| `MINIMALAD_RENDERER=warp` | Drawing without a GPU |
| `MINIMALAD_RENDERER=stuck` | Acts like a graphics driver that never finishes loading |
| `MINIMALAD_RENDERER=intel` | Uses the graphics card whose name contains this text |
| `MINIMALAD_SENSORS=off` | Asks neither the graphics card nor any temperature sensor |
| `MINIMALAD_SENSORS=stuck` | Acts like a driver that never answers when asked for a temperature |
| `MINIMALAD_DPI` | Draws as if the monitor had this DPI |
| `MINIMALAD_SERVICE_EXE` | For the build: the service program to embed |
