# MinimalAD Rust Native — Windows 11 纯原生高性能监控、开发者防病毒与系统工具套件

[English](README.md) | **简体中文**

**MinimalAD Rust Native**（`v2.0.0`，`rust-native` 分支）是对 MinimalAD 的纯 **Rust（Edition 2024）** Windows 11 x64 原生完整重写——彻底移除 C# / .NET 8 / WPF，全面基于 **Win32 + Direct3D 11 + DXGI Flip Model + Direct2D 1.1 + DirectWrite + Media Foundation + WASAPI + 离线 WinRT OCR** 原生构建。

- **零额外运行时**：单文件 **`2.97 MB`** 独立 `MinimalAD.exe`（静态链接 CRT，内置 `MinimalAD.Service.exe`）。无需安装 `.NET 8 Runtime`、无需 `WebView2`、无 `Electron`、无 `Chromium`。
- **后台常驻内存骤降 80%**：Windows Service 后台空闲 **`2.88 MB`** + 托盘与原生任务栏监控 **`5.55 MB`** = 全部常驻私有内存仅 **`8.43 MB`**（稳态空闲 CPU **`0.0000%`**，仅 `13` GDI / `7` USER 对象），较 C# v1.0.11（`41–43 MB`）大幅下降。
- **毫秒级原生启动**：冷/热启动到可交互 GPU 加速 Fluent 界面中位数仅 **`119.5 ms`**（典型 `109–124 ms`，较 C# `382–897 ms` 快 **`3.2× – 7.2×`**）。
- **100% 功能迁移 + 原生升级**：新增交互式**磁盘空间 Squarified Treemap 可视化**、内置**开发者实时性能监控浮窗（Dev HUD）**、运行时 AVX2/SSE2 **SIMD 图像处理引擎**（4K 帧差提速 **`5.48×`**），并完整兼容迁移原 C# `config.json`、HKCU 偏好与隔离区数据。

> **保留原始 C# 基准**：原 C# + .NET 8 + WPF 版本完整保留在 `main` 分支，未做破坏或覆盖。
> **使用 Mac？** 对应 macOS 14+ 原生版本请见 [MinimalAD for macOS](https://github.com/xyufr/MinimalAD-mac)。

---

## 实机原生 Direct2D 渲染界面预览

| Light 浅色主题（总览） | Sunny 暖阳主题（总览） | Dark 深色主题（总览） |
| :---: | :---: | :---: |
| ![总览 Light](docs/images/rust-native/01-overview-light.png) | ![总览 Sunny](docs/images/rust-native/02-overview-sunny.png) | ![总览 Dark](docs/images/rust-native/03-overview-dark.png) |

| 实时性能监控与折线图 | 交互式磁盘 Treemap 可视化 | macOS Stats 风格性能浮窗 |
| :---: | :---: | :---: |
| ![性能监控](docs/images/rust-native/04-performance-dark.png) | ![磁盘 Treemap](docs/images/rust-native/05-disk-treemap-sunny.png) | ![性能浮窗](docs/images/rust-native/14-performance-flyout-sunny.png) |

| Windows 11 任务栏三种模式 | 原生一键安装界面 | 开发者自身性能监控浮窗 |
| :---: | :---: | :---: |
| ![任务栏模式](docs/images/rust-native/15-taskbar-monitor-modes.png) | ![原生安装器](docs/images/rust-native/16-native-installer.png) | ![开发者 HUD](docs/images/rust-native/17-developer-perf-hud.png) |

---

## 核心功能模块（17 Crate Cargo Workspace）

- **原生 GPU Fluent UI 渲染引擎（`minimalad-renderer`, `minimalad-ui`）**：Direct3D 11 + DXGI `FLIP_DISCARD` + Direct2D 1.1 + DirectWrite（`Segoe UI Variable`），支持 DWM Mica/圆角、25 个纯矢量几何图标（无 Emoji 替代）、Light / Sunny / Dark 三种主题实时无重启切换、英/法/简体中文（`573` 词条 100% 校验对齐）、Per-Monitor V2 高 DPI（`100%–200%`）、纯事件驱动渲染（静态不空转 60 FPS）、WARP 软件回退、GPU 设备丢失自动恢复，且窗口最小化到托盘后彻底释放 GPU Surface。
- **Windows 11 原生任务栏性能监控与浮窗（`minimalad-performance`）**：原生 `Shell_TrayWnd` 分层 DIB 窗口，**零 Explorer DLL 注入**；支持 Compact / Standard / Graph 三种模式、小组件自动避让、多显示器副屏任务栏、`TaskbarCreated` 重启自动恢复、`FloatingDocked` / `TrayOnly` 回退；全原生零 WMI 热路径采集（`GetSystemTimes` / `GlobalMemoryStatusEx` / `NtQuerySystemInformation` / `CallNtPowerInformation` / `GetIfTable2` / 按需懒加载 PDH、DXGI 与动态 `nvml.dll`）；内置 Microsoft Defender (`MsMpEng.exe`) AM-PPL 监控、开发进程关联告警、三级定长环形历史缓冲（`60s / 5m / 30m / 24h`）与每核心 / Top 10 进程浮窗。
- **内置开发者性能监控浮窗（Developer Performance Overlay）**：默认关闭（零后台开销），可在设置或按 `Ctrl+Shift+F12` 开启，实时展示 MinimalAD 自身 CPU%、Private Bytes、Working Set、Private Working Set、峰值内存、线程数、句柄数、GDI/USER 对象、FPS、帧/渲染/采样耗时、启动时间、IPC 延迟，并支持 CSV/JSON 导出。
- **高性能磁盘空间分析与 Treemap（`minimalad-disk`）**：紧凑型 `u32` Arena + UTF-8 字符串池 + `FileIdBothDirectoryInfo` + `GetCompressedFileSizeW`（实测达 **`289,217 文件/秒`**），支持 NTFS 压缩/稀疏实际占用、硬链接去重、重解析点与 OneDrive 云占位文件安全处理、交互式 Squarified Treemap、Top 250 大文件、文件类型汇总、暂停/取消与受保护系统路径安全删除。
- **系统垃圾清理与启动项管理（`minimalad-cleanup`, `minimalad-startup`）**：完整保留 7 类清理与 TOCTOU 句柄锁定校验安全删除（`FILE_SHARE_NONE` + `GetFinalPathNameByHandleW` + `FileDispositionInfo` + 24 小时临时文件保护）；启动项覆盖 Run / RunOnce / 启动文件夹 / 计划任务，支持离线 `WinVerifyTrust` + Windows Catalog 数字签名校验与 12 字节 `StartupApproved` 开关。
- **截图、标注、滚动截屏与离线 OCR（`minimalad-capture`, `minimalad-ocr`）**：全屏/区域/DWM 活动窗口截图、全套标注工具与增量撤销重做、运行时 AVX2/SSE2/标量 SIMD 马赛克与模糊、分块 Deflate 压缩滚动拼接（支持 PNG/JPEG/BMP/无损 A4 PDF，保留 5000 万像素 PDF 安全上限）以及 100% 离线 WinRT OCR（英/法/简中）。
- **GPU 加速屏幕录制（`minimalad-recording`）**：Media Foundation 硬件优先 H.264（Intel Quick Sync / NVIDIA NVENC / AMD AMF，无硬件编码器自动软编回退）+ AAC 160 kbps + WASAPI Loopback 系统内录，支持 30/60 FPS、鼠标点击光圈与 1.8× 局部放大镜头特效，停止后立即释放全部 GPU 与音频资源。
- **轻量开发者防病毒与 Windows Service（`minimalad-antivirus`, `minimalad-service`, `minimalad-ipc`）**：64 KB 流式 ClamAV 格式引擎（`.hsb` SHA-256、`.hdb` MD5、`.ndb` Aho-Corasick 字节模式、`.cvd`/`.cld`）、扫描缓存（`26.6×` 提速）、可信开发目录构建产物过滤、0x5A XOR 隔离区（`.madq`）、原生 `ReadDirectoryChangesW` 实时监控、按需外部官方 ClamAV 联动、原生 Windows Service (`MinimalADService`)、SDDL 安全加固 Named Pipe IPC，以及严格只读的 WSC 合规审计。

---

## 实机性能对比摘要（Windows 11 Pro Build 26200, i5-7400, GTX 1050）

| 指标 | C# v1.0.11 基准 | Rust Native v2.0.0 实测 | 提升幅度 |
| :--- | :---: | :---: | :---: |
| Windows Service 空闲 Private Bytes | `9.51 MB` | **`2.88 MB`**（`0.00%` CPU） | **`-69.7%`** |
| 托盘 + 默认任务栏监控 Private Bytes | `31.73 – 33.75 MB` | **`5.55 MB`**（`0.00%` CPU，`13` GDI） | **`-82.5%` ～ `-83.6%`** |
| 全部后台常驻（服务 + 托盘监控） | `41.24 – 43.26 MB` | **`8.43 MB`** | **`-79.6%` ～ `-80.5%`** |
| 主界面打开（物理 Private WS / 虚拟 Commit） | `143.89 – 170.74 MB` | **`26.91 MB` Priv WS / `61.32 MB` Commit** | **`-57.4%` ～ `-64.1%`** |
| 冷 / 热启动至可交互窗口 | `896.6 ms` / `382 ms` | **`123.7 ms`** / **`119.5 ms` P50** | **快 `3.2× – 7.2×`** |
| EICAR 检出 / 热缓存 200 文件 / 开发产物跳过 | `11.22 ms` / `37.71 ms` / `18.78 ms` | **`0.114 ms`** / **`9.51 ms`** / **`0.378 ms`** | **快 `4× – 98×`** |
| 单文件 EXE 体积 / 额外运行时需求 | `2.52 MB` + ~200 MB .NET 8 | **`2.97 MB` + 0 MB 运行时** | **彻底零额外运行时** |

完整实测报告：
- [性能对比报告](docs/PERFORMANCE_COMPARISON.md)
- [内存与 GPU 资源分析](docs/MEMORY_ANALYSIS.md)
- [稳定性与安全性报告](docs/STABILITY_REPORT.md)
- [功能迁移验收清单](docs/FEATURE_PARITY.md)
- [WSC 合规研究说明](docs/WSC_INTEGRATION_RESEARCH.md)

---

## 单 EXE 安装、便携模式与命令行参数

### 一键安装
1. 下载或构建 `dist/MinimalAD.exe`（`2.97 MB`，无需安装 `.NET` 或 `WebView2`）。
2. 双击运行打开原生图形安装界面，可选择**一键安装**（默认安装至 `C:\Program Files\MinimalAD\`，数据目录 `C:\ProgramData\MinimalAD\`，用户配置 `%LOCALAPPDATA%\MinimalAD\`）或**便携模式（Portable Mode）**；如需注册后台服务会自动申请 UAC 授权。
3. 从 C# v1.0.x 升级时，会自动备份旧配置并无损迁移设置。

> **代码签名与 SmartScreen 说明**：当前开源构建**尚未配备商业 Authenticode 代码签名证书**，首次运行可能触发 Windows SmartScreen 提示。运行前请使用 `Get-FileHash .\MinimalAD.exe` 核对 `dist/MinimalAD.exe.sha256`。
> **请保持 Microsoft Defender 开启**：MinimalAD 严禁关闭 Defender 或伪造 Windows Security Center 状态，内置轻量特征库不替代 Defender。

### 命令行选项
```powershell
MinimalAD.exe                          # 启动（首次在非安装目录双击进入原生安装器）
MinimalAD.exe --portable               # 便携模式直接运行
MinimalAD.exe --minimized              # 最小化至托盘并启动任务栏性能监控
MinimalAD.exe --install                # 打开原生图形安装界面
MinimalAD.exe --silent                 # 静默安装/卸载（配合 --install 或 --uninstall）
MinimalAD.exe --install-service-only   # 安装或更新程序与 MinimalADService（需管理员权限）
MinimalAD.exe --no-auto-install        # 跳过安装向导直接进入主界面
MinimalAD.exe --show-performance       # 启动时打开性能监控浮窗
MinimalAD.exe --uninstall              # 卸载程序、服务、开机自启与安装列表项（保留数据）
MinimalAD.exe --uninstall --purge-data # 彻底卸载并删除配置与数据目录
MinimalAD.exe --check-service          # 检查内置服务载荷与 SCM 服务状态
```

### 卸载
可在 Windows **设置 → 应用 → 已安装的应用** 中一键卸载，或运行 `.\scripts\uninstall.ps1`（附加 `-PurgeData` 彻底清理数据）。

---

## 从源码构建、测试与打包

环境要求：Windows 11 x64、Rust stable（Edition 2024，`x86_64-pc-windows-msvc`）与 Visual Studio C++ 构建工具 / Windows 11 SDK。

```powershell
# 构建全部 17 个 Workspace Crate（release：opt-level=3、fat LTO、静态 CRT）
.\scripts\build.ps1

# 执行格式检查、Clippy 零警告检查与全部 33 项单元测试
.\scripts\test.ps1

# 生成单文件 dist/MinimalAD.exe、SHA-256、Portable ZIP 与性能报告
.\scripts\package.ps1

# 运行实机性能基准并生成对比 JSON
.\scripts\benchmark.ps1 -Seconds 15
.\scripts\compare-performance.ps1
```

最终交付产物（`dist/`）：
- `dist/MinimalAD.exe`
- `dist/MinimalAD.exe.sha256`
- `dist/MinimalAD-portable.zip`
- `dist/benchmark-report.json`
