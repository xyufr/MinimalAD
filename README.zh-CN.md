# MinimalAD — Windows 11 轻量级防病毒与性能监控工具

[English](README.md) | **简体中文**

MinimalAD 把任务栏性能监控、手动和实时病毒扫描、硬盘空间分析、垃圾清理、启动项检查、截图和录屏放进一个小程序里。本分支是 **MinimalAD Rust Native**：用 Rust 完整重写，界面由程序自己通过 Direct2D 和 DirectWrite 绘制，不需要 .NET、WebView 或其他运行时。

> **使用 Mac？** [MinimalAD for macOS](https://github.com/xyufr/MinimalAD-mac) 包含性能监控和截图工具，不含防病毒功能。

![MinimalAD 总览页：实时数值与 Defender 设置](docs/images/rust-native-claude/main-dark-zh.png)

| Light，英文 | Sunny，法文 |
|---|---|
| ![Light 主题英文总览页](docs/images/rust-native-claude/main-light-en.png) | ![Sunny 主题法文总览页](docs/images/rust-native-claude/main-sunny-fr.png) |

> **请保持 Microsoft Defender 开启。** 内置特征库只有 16 条基础特征，不能替代 Defender。

## 与 C# 版对比

| 同一台电脑实测 | C# 1.0.11 | Rust 2.0.0 |
|---|---:|---:|
| 托盘加任务栏监控条，私有内存 | 45.0 MB | **9.7 MB** |
| 防护服务，私有内存 | 11.3 MB | **2.9 MB** |
| 打开主窗口，私有内存 | 95.9 MB | **64.0 MB** |
| 热启动到窗口可见 | 1192 ms | **293 ms** |
| 从托盘再次打开主窗口 | **64 ms** | 180 ms |
| 1080p 30 帧录屏，CPU | 14.9 % | **1.9 %** |
| 程序文件 | 2.5 MB，另需 .NET 8 | 5.5 MB，无需其他组件 |

硬盘扫描速度大致相同。部分目标没有达到，部分测试还没有做，详见（英文）：[性能](docs/PERFORMANCE_COMPARISON.md)、[内存](docs/MEMORY_ANALYSIS.md)、[稳定性](docs/STABILITY_REPORT.md)、[功能核对](docs/FEATURE_PARITY.md)。

## 功能

### 性能监控

![显示七项数值的任务栏监控条](docs/images/rust-native-claude/strip-standard.png)

- **任务栏**：默认显示 CPU、内存和 Defender，可加上 GPU、硬盘、网络和 MinimalAD 自身占用。三种样式，顺序、颜色和字体可调。监控条是独立窗口，不向 Explorer 注入任何代码。
- **[详细面板](docs/images/rust-native-claude/panel-sunny-en.png)**：各核心使用率、60 秒到 24 小时的曲线、温度，以及 CPU、内存、硬盘占用前十的程序。
- **Defender 提醒**：`MsMpEng.exe` 持续占用较高 CPU 时通知，并记录当时运行的开发工具。
- **Defender 扫描设置**：把扫描限制在 5 % CPU，排除可信开发目录的构建文件夹，也可恢复默认。不会关闭 Defender。
- 可导出 CSV；[开发者浮层](docs/images/rust-native-claude/developer-overlay-dark-en.png)显示程序自身的占用。

### 防病毒

- 内置引擎支持 ClamAV 特征（`.hsb`、`.hdb`、`.ndb`、`.cvd`、`.cld`），也可使用你自己安装的官方 ClamAV Windows 版，按需运行。
- 由服务实时保护所选文件夹；隔离区可恢复文件；特征源使用 HTTPS。
- 未变化的文件有扫描缓存，可信开发目录中的构建产物会跳过。

### 硬盘空间、垃圾清理和启动项

![文件夹空间占用图](docs/images/rust-native-claude/disk-map-dark-en.png)

- **硬盘空间**：目录树、占用图、最大的 250 个文件和文件类型，按实际占用统计。确认后移到回收站或永久删除。Windows、`Program Files` 和用户文件夹受保护。
- **[垃圾清理](docs/images/rust-native-claude/cleanup-sunny-en.png)**：临时文件、缩略图、崩溃报告、较旧的更新下载和回收站。选择并确认之前不会删除任何内容；最近的文件和正在使用的文件会保留；不碰浏览器数据、文档和开发工具缓存。
- **[启动项](docs/images/rust-native-claude/startup-light-zh.png)**：来自注册表、启动文件夹和计划任务，显示发布者和签名。可以禁用，不会删除。

### 截图和录屏

![带标注和工具条的截图](docs/images/rust-native-claude/screenshot-light-en.png)

- **截图**（`F1`）：形状、箭头、画笔、荧光笔、马赛克、文字、橡皮擦和取色器。可复制、保存、钉在屏幕上，或离线识别文字。
- **滚动截屏**：保存为 PNG、JPEG、BMP 或 A4 分页的 PDF。
- **[录屏](docs/images/rust-native-claude/recording-ready-light-en.png)**（`Ctrl+F1`）：录制区域或整个显示器，30 或 60 帧，包含电脑声音，从不录麦克风，可加鼠标特效，保存为 MP4。按 `Esc` 取消。

两个快捷键都可在“截图”页更改。所有内容只保留在本机。

## 安装

从 [Releases](https://github.com/xyufr/MinimalAD/releases/latest) 下载 `MinimalAD.exe`，启动后点击“安装”，或选择“不安装，直接运行”。`MinimalAD-portable.zip` 是便携版，数据都在自己的文件夹里。2.0 之前的版本是 C# 版。也可以自己[构建程序](#构建和测试)。

程序**没有数字签名**，因为没有证书，SmartScreen 可能会警告。真实安装只做过一次（覆盖 C# 版）；更新和卸载只有自动化测试。安装、更新、卸载和命令行说明见 [docs/INSTALLATION.md](docs/INSTALLATION.md)（英文）。

从 C# 版更新会保留设置、特征库和隔离区。

## Windows 安全中心

MinimalAD 不会在 Windows 安全中心注册为防病毒软件，也不会伪装成已注册。微软要求加入 Microsoft Virus Initiative、服务以受保护进程运行，并提供签名的内核驱动，独立项目无法满足。“病毒防护 → 安全中心审计”只读取并显示状态。详见 [docs/WSC_INTEGRATION_RESEARCH.md](docs/WSC_INTEGRATION_RESEARCH.md)。

## 构建和测试

需要 Windows 11 x64、`x86_64-pc-windows-msvc` 的最新稳定版 [Rust](https://rustup.rs)，以及带 Windows SDK 的 Visual Studio C++ 生成工具。

```powershell
.\scripts\test.ps1       # 格式、静态检查和全部测试
.\scripts\build.ps1      # target\native\release\MinimalAD.exe
.\scripts\package.ps1    # dist\：程序、SHA-256、便携 ZIP、性能报告
```

---

## Taskbar Performance Monitor（Windows 11 任务栏实时性能监控）

- **原生零注入任务栏集成**：使用原生 Win32 分层窗口 (`UpdateLayeredWindow` + DIB Section) 显示在任务栏上方、托盘左侧，不修改 Explorer 进程、不使用 DLL 注入。它是独立窗口，MinimalAD 忙碌时任务栏仍可正常使用；也可选择带背景的浮动窗口 (`FloatingDocked`) 或仅托盘提示 (`TrayOnly`)。
- **7 类真实系统指标（默认仅显示 CPU / RAM / DEF）**：
  - `CPU`：总使用率（`GetSystemTimes`）、实时睿频频率（`CallNtPowerInformation` + PDH）、温度（低频 ACPI 传感器，不可获取时显示 `N/A`）及详细面板各核心使用率（`NtQuerySystemInformation`）。
  - `RAM`：使用率、已用/总容量（`GlobalMemoryStatusEx`）。
  - `GPU`：使用率、显存占用（Windows GPU PDH 计数器 + DXGI，按需加载）及温度（可选 `nvml.dll` 动态加载，无依赖且无需管理员权限）。
  - `SSD`：实时读/写速度（PDH `PhysicalDisk`）及温度（NVMe/SATA IOCTL 低频采样，不可获取时显示 `N/A`）。
  - `NET`：实时下载/上传速度（`GetIfTable2` 64 位物理网卡计数器）。
  - `DEF`：独立监控 `MsMpEng.exe`（通过 `NtQuerySystemInformation` 无需管理员即可穿透 AM-PPL 读取 CPU、内存、磁盘 I/O）、24 小时平均/峰值 CPU、运行模式（Active/Passive/Disabled/Unknown）、实时保护状态与高占用告警日志（自动关联 Visual Studio / MSBuild / dotnet / NuGet）。
  - `AV`：MinimalAD 自身（UI + Windows Service）CPU 与内存占用。
- **三种显示模式与自定义配置**：支持 `Compact`（紧凑数字）、`Standard`（名称+数值+进度条）、`Graph`（名称+数值+微型实时曲线）；支持拖动调整指标顺序、自定义颜色/字体/间距、刷新频率（`500ms` / `1000ms` / `2000ms` / `5000ms`）、历史保留（`1h`–`24h`）、CSV 历史导出与恢复默认设置。详细实测数据请见 [docs/PERFORMANCE_MONITOR_TEST_REPORT.md](docs/PERFORMANCE_MONITOR_TEST_REPORT.md)。

### 可选：使用 WiX v4 构建 `.msi` 安装包

```powershell
wix build installer\MinimalAD.wxs -arch x64 -d ServiceDir=dist\service -d UiDir=dist\ui -o dist\MinimalAD-1.0.12-x64.msi
```

## 项目结构

| 文件夹 | 内容 |
|---|---|
| `crates/` | Rust 版，说明见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)（英文） |
| `assets/`、`signatures/` | 三种语言的文字、图标、基础特征库 |
| `scripts/`、`benchmarks/` | 构建、测试、打包、测量及结果 |
| `src/`、`tests/`、`installer/` | C# 版，未改动，作为参考 |
| `docs/` | 各种报告 |
