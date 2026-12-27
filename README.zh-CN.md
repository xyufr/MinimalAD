# MinimalAD — Windows 11 轻量级开发者防病毒与任务栏性能监控工具

[English](README.md) | **简体中文**

**MinimalAD** 是一款使用 **C# + .NET 8 + WPF + Windows Service + 原生 Win32/PDH/NT API** 开发的 Windows 11 Pro x64 极简轻量级防病毒与系统性能监控工具，内置截图标注、录屏、启动项检查、垃圾清理和硬盘空间分析功能，专为 **Visual Studio、MSBuild、.NET** 等软件开发工作流优化设计。

> **使用 Mac？** 对应的 macOS 版在 [MinimalAD for macOS](https://github.com/xyufr/MinimalAD-mac)，支持 macOS 14 及以上，包含性能监控和截图工具，不含防病毒功能。

![MinimalAD 硬盘空间标签页、性能详细面板、截图工具条和录屏工具条（Sunny 主题）](docs/images/minimalad-overview.webp)

- **零膨胀**：无广告、无浏览器插件、无 VPN、无弹窗推广，不使用 Electron 或 WebView2。
- **极低开销**：后台防病毒服务稳态空闲 CPU **`0.0000%`**（私有内存 **`9.51 MB`**）；新增 **Taskbar Performance Monitor** 性能监控模块平均 CPU 占用 **`< 0.1%`**，增量内存远低于 **`15 MB`**。这个数字只指监控模块；整个托盘程序占用更多，打开主窗口或详细面板时最高，关闭后会自动释放不再使用的内存。
- **Windows 11 原生任务栏实时监控（Taskbar Performance Monitor）**：参考 TrafficMonitor / TaskbarMonitor / macOS Stats 设计，无需 DLL 注入或修改 Explorer 进程，直接在 Windows 11 任务栏右侧显示实时性能指标（默认精简显示 **CPU / RAM / DEF**），支持 **Compact / Standard / Graph** 三种显示模式、浅色/深色主题自动切换、每显示器 DPI 缩放、多显示器副屏任务栏及 Explorer 重启自动恢复，并提供浮动停靠窗口和系统托盘两种兼容备选模式。
- **Microsoft Defender (`MsMpEng.exe`) 专项监控与告警**：基于原生 `NtQuerySystemInformation` 无需管理员权限即可实时读取 `MsMpEng.exe` 的 CPU、内存与磁盘读写速度，统计 24 小时平均/峰值 CPU、运行模式（`Active` / `Passive` / `Disabled` / `Unknown`）与实时保护状态；当 Defender CPU 持续超限（默认 `>= 30%` 持续 `10s`）时自动发送 Windows 通知并记录同期活跃开发进程（Visual Studio / MSBuild / dotnet / NuGet）。
- **macOS Stats 风格点击展开详细面板**：点击任务栏监控条即可展开 Fluent Design 详细面板，展示 CPU 各逻辑核心使用率、CPU/RAM/GPU/DEF 实时历史曲线（支持 `60s` / `5m` / `30m` / `24h`）、CPU/内存/磁盘 I/O 前 10 进程排名、Defender 状态、MinimalAD 自身资源占用以及 Windows 任务管理器快捷入口。
- **截图与标注**：按 `F1`（可在“总览”页的“截图和录屏设置”中更改，也可在此分别设置截图和视频的保存目录），或使用托盘菜单、主界面的“截图”按钮。按快捷键时默认选中当前窗口（可在“截图和录屏设置”中取消），也可拖动另选区域；之后可用形状、箭头/折线、画笔、荧光笔、马赛克、文字和橡皮擦标注（支持撤销/重做），也可用取色器复制色值，再复制、保存或钉在屏幕上。每个工具选过的粗细、颜色和样式会保留到下次截图。截图只保留在本机。
  - 点击**识别文字**（`Ctrl+T`），可把选区中的文字转成可编辑、可复制的文本；钉在屏幕上的图片也可通过右键菜单识别。识别使用 Windows 自带的离线 OCR，可在 Windows **设置 → 时间和语言 → 语言和区域**中添加语言。小字、数字和标点可能识别错，版本号和错误代码请核对后再用。
  - 选择马赛克后，可自由涂抹或拖出矩形、椭圆。按住 `Shift` 可画正方形或圆形。网格按钮调节颗粒大小，圆点调节画笔粗细。遮挡敏感文字建议使用实心黑块，导出前检查遮挡范围。还可以选择三档柔化模糊，或用调色板和取色器绘制纯色矩形、椭圆。
- **录屏**：按 `Ctrl+F1`（可在“截图和录屏设置”中更改），点击“截图”按钮旁的“录屏”，或使用托盘菜单，然后拖动选择区域，单击则选择整个显示器。开始前可拖动边框的边或角调整大小，拖动中间的圆形手柄移动区域。随后出现一个小条，可先摆好窗口，点击“开始”后才开始录制；也可再按 `Ctrl+F1` 开始，录制中再按则停止。录制时小条显示时长，可暂停、取消和停止；小条和区域边框不会出现在视频中。停止后视频保存为 MP4（H.264 + AAC，最高 30 帧/秒，包含鼠标指针），默认位于桌面（可在“截图和录屏设置”中更改），并自动在资源管理器中选中。点击“取消”或按 `Esc` 会结束录制，并把视频移到回收站；录制期间其他程序收不到 `Esc`。视频包含电脑播放的声音，不含麦克风；点击小条上的喇叭按钮可静音。为方便演示，小条上的鼠标按钮可切换视频中的两种特效，也可关闭：一种是指针带彩色光圈、每次点击显示扩散波纹（左键红色、右键蓝色），不放大；另一种是点击的位置平滑地局部放大约一秒，不带颜色。所选特效会保留到下次录制。超过约 4096 × 2304 像素的区域会缩小。
- **启动项检查**：“启动项”标签页列出登录或开机时启动的程序，来源包括注册表 `Run` / `RunOnce`、启动文件夹和计划任务，并显示发布者、来源和启用状态。计划任务的名称旁带有标签，因为任务管理器不会列出它们。文件不存在、没有有效签名、位于临时目录等情况会给出提示，但这些都不等于文件有害。默认只显示已启用的项，取消勾选“只显示已启用”可查看其余项。可以打开文件位置、扫描该文件，或启用、禁用某一项。禁用使用任务管理器或任务计划程序中的同一个设置，不会删除任何内容；对所有用户生效的项需要管理员授权。仅运行一次的项和 Windows 自带任务不能切换。列表不包含服务、应用商店应用和其他用户的设置。
- **系统垃圾清理**：“垃圾清理”标签页查找临时文件、缩略图缓存、崩溃转储和错误报告、较旧的 Windows 更新下载缓存以及回收站，并列出每一类的说明、位置、大小和文件数。扫描只读取；勾选类别并确认后才会永久删除。崩溃报告、更新缓存和回收站默认不勾选。正在使用的文件、24 小时内的临时文件和链接指向的内容都会保留，清理后会说明释放了多少、保留了多少以及原因。系统文件夹需要管理员授权才能查看大小和清理。不会改动注册表、浏览器数据、文档和下载文件夹、`Windows.old`、还原点和开发工具缓存。
- **硬盘空间**：“硬盘空间”标签页显示磁盘或文件夹中的空间被什么占用。打开时不会自动扫描；点击某个磁盘、选择文件夹或点击“开始扫描”（默认扫描你的用户文件夹）后才开始。目录树可以排序和展开；“大文件”列出最大的 250 个文件并可查看详情；“文件类型”按扩展名汇总，点击某个类型可查看其中最大的文件。统计的是实际占用的磁盘空间：压缩文件和仅存于云端的文件按实际占用计算，有多个硬链接的文件只计一次，不跟随链接。扫描只读取。可删除单项，也可勾选多项一起删除，确认后移到回收站或永久删除；如果回收站放不下，Windows 会先询问，再永久删除。Windows 目录、`Program Files`、用户文件夹等不能在这里删除。只允许管理员查看的文件夹不计入统计，会单独列出。关闭窗口时会丢弃扫描结果，以释放内存。
- **三种界面主题**：主界面右上角调色板图标可即时切换 `Light`（默认）/ `Sunny`（暖米色）/ `Dark`，按用户保存；性能详细面板在主题为 `Auto` 时跟随界面主题，任务栏监控条仍跟随 Windows 任务栏深浅色。
- **滚动截屏**：选择可以滚动的区域，点击工具条上的滚动截屏按钮，会自动向下滚动到底并拼成一张长图，按 `Esc` 可提前停止。停下后选区不会关闭：可以拖动下边缘的手柄，或继续滚动来多截一些，满意后点“完成”。可保存为 PNG、JPEG、BMP 或 A4 分页的 PDF；内容特别长（超过 5000 万像素）时只能保存为 PDF。页面里自带滚动条的代码框只保留显示出来的部分。带动画的内容可能会提前结束，以管理员身份运行的程序无法自动滚动。
- **应用内升级**：主窗口显示当前版本，GitHub 上有新版时会提示。确认后自动下载、核对 SHA-256、安装并重启。自动检查可以关闭，详见[更新](#更新)。
- **完全解耦独立运行**：性能监控模块完全独立于防病毒服务，即使未安装或未启动 `MinimalADService`，性能监控功能仍可独立正常运行。
- **开发者友好**：内置未变化文件扫描缓存（`6.9x` 提速）与可信开发目录构建产物智能过滤（自动跳过 `bin/`、`obj/`、`.vs/`、`.git/`、`.pdb`、`.ilk`、`.nupkg` 等编译中间文件）。
- **真实防病毒引擎**：支持集成官方 **Cisco Talos ClamAV Windows x64**（`clamscan.exe` / `freshclam.exe`，按需调用零常驻内存）并内置高性能 **ClamAV 兼容格式引擎**（`.hsb` SHA-256、`.hdb` MD5、`.ndb` Hex 字节模式、`.cvd`/`.cld` 容器解析）。
- **严格合规、绝不伪造 WSC 状态**：内置只读 Windows Security Center 合规审计器，明确报告微软 MVI / ELAM / AM-PPL 官方门槛，绝不使用未公开接口或非法篡改 Microsoft Defender。

---

## 下载与安装

系统要求：Windows 11 x64，以及 **.NET 8 桌面运行时**（程序不自带运行时）：

```powershell
winget install Microsoft.DotNet.DesktopRuntime.8
```

1. 从 [Releases](https://github.com/xyufr/MinimalAD/releases/latest) 下载 `MinimalAD.exe`。
2. 双击运行并同意管理员授权。程序会自动安装到 `C:\Program Files\MinimalAD`，注册后台服务 `MinimalADService`，并设置登录后自动启动、最小化到托盘。拒绝授权时以独立模式运行，不安装后台服务。
3. 以后从 `C:\Program Files\MinimalAD\MinimalAD.exe` 打开；安装程序不会创建快捷方式，下载的文件可以删除。

程序没有数字签名，Windows 可能显示 SmartScreen 提示。运行前可以用发布页上的 SHA-256 核对文件：

```powershell
Get-FileHash .\MinimalAD.exe
```

> **请保持 Microsoft Defender 开启。** 内置特征库目前只有 16 条基础条目，不能代替 Defender。

### 界面语言与主题

主界面右上角的地球图标切换语言（English / Français / 简体中文，默认英文），调色板图标切换主题（Light / Sunny / Dark，默认 Light）。两项都会立即生效并自动保存。

### 更新

点击主窗口顶部的**检查更新**。MinimalAD 启动后不久会向 GitHub 查询最新版本，之后每天查询一次，有新版时会弹出通知；取消勾选“总览”页的**自动检查更新**即可关闭。在你点击**升级到 v…**并确认之前，不会下载任何文件。下载的文件会与 GitHub 公布的 SHA-256 核对，再由 Windows 请求管理员授权，然后更新界面程序和后台服务并自动重启，已有配置会保留。如果拒绝授权，当前版本会继续运行。

1.0.2 及更早版本没有升级按钮。这些版本或需要手动更新时，请先从托盘退出 MinimalAD，再用新版 `MinimalAD.exe` 以管理员身份重新安装，这会同时更新界面程序和后台服务，已有配置会保留：

```powershell
Start-Process .\MinimalAD.exe -ArgumentList '--install-service-only' -Verb RunAs
```

直接双击新版只会打开新界面，不会更新已安装的后台服务。

### 卸载

在 Windows“设置 → 应用 → 已安装的应用”中卸载 MinimalAD，或运行 `MinimalAD.exe --uninstall`。配置、特征库和隔离区默认保留在 `C:\ProgramData\MinimalAD`；加上 `--purge-data` 会一并删除。

---

## 重要技术声明：Windows Security Center (WSC) 与 Microsoft Defender Disabled Mode

经过对微软官方文档与本机 Windows 11 Pro Build 26200 环境的核查，**独立/开源项目无法满足微软官方强制的 WSC 第三方防病毒注册门槛**：
1. 必须加入 **Microsoft Virus Initiative (MVI)**（含年度独立实验室认证）并签署 NDA 获取私有 WSC Provider SDK 写入接口；
2. 注册服务进程必须以 **Protected Process Light (`AM-PPL`)** 运行；
3. 必须配套微软 WHQL 签名且携带 Early Launch EKU (`1.3.6.1.4.1.311.61.4.1`) 与 `MSELAMCERTINFOID` 资源的 **ELAM 内核驱动**。

因此，MinimalAD **严禁伪造 WSC 状态或绕过安全机制**，不会强制关闭 Microsoft Defender。详细研究结论与微软官方推荐的 **Windows 11 Dev Drive + Defender Performance Mode** 合规提速方案，请参见 [docs/WSC_INTEGRATION_RESEARCH.md](docs/WSC_INTEGRATION_RESEARCH.md)。

---

## 项目结构

```text
MinimalAD/
├── MinimalAD.sln                        # Visual Studio 2022/2026 完整解决方案
├── Directory.Build.props                # 统一 net8.0-windows7.0 / win-x64 构建配置
├── global.json                          # .NET 8 SDK 版本配置
├── signatures/                          # 基础 ClamAV 兼容特征库 (.hsb/.hdb/.ndb/manifest.json)
├── src/
│   ├── MinimalAD.Core/                  # 核心引擎、特征库解析与更新、扫描缓存、开发目录过滤、隔离区、只读 WSC 审计、原生性能采集器与环形缓冲区 (Performance/)、截图选区、撤销、识别文本处理、长图拼接与 PDF 生成 (Screenshot/)、硬盘空间扫描与删除规则 (DiskUsage/)、更新检查与下载 (Update/)
│   ├── MinimalAD.Service/               # Windows Service 后台服务 (MinimalADService) + Named Pipe IPC
│   ├── MinimalAD.UI/                    # WPF 图形界面 + 系统托盘图标 (NotifyIcon) + Windows 11 任务栏性能监控组件与 Fluent 详细面板 (Performance/) + 截图标注、滚动截屏与文字识别 (Screenshot/) + 录屏 (Recording/) + 硬盘空间标签页 (DiskUsage/) + 界面主题 (Themes/) + 英文、法文和中文资源 (Localization/)
│   └── MinimalAD.Installer/             # 安装程序 / 卸载程序 / WSC 审计 / EICAR 测试 / 性能与稳定性基准工具 (MinimalAD.Setup.exe)
├── installer/
│   ├── Build-SingleExe.ps1              # 一键构建单文件 MinimalAD.exe（内置服务载荷）
│   ├── Install-MinimalAD.ps1            # 一键构建与安装脚本（支持可选集成官方 ClamAV x64 ZIP）
│   ├── Uninstall-MinimalAD.ps1          # 完整清理卸载与 Defender 复核脚本
│   ├── Set-DefenderCpuLimit5.ps1        # 将 Microsoft Defender 扫描 CPU 上限设为 5%
│   └── MinimalAD.wxs                    # WiX Toolset v4 MSI 安装包定义文件
├── tests/
│   └── MinimalAD.Tests/                 # xUnit 自动化单元与集成测试（含防病毒核心、性能监控、截图与更新逻辑测试）
└── docs/
    ├── WSC_INTEGRATION_RESEARCH.md      # 微软 WSC / MVI / ELAM / AM-PPL 官方机制与技术阻碍报告
    ├── ACCEPTANCE_TEST_REPORT.md        # 防病毒核心验收测试与 CPU/内存/磁盘对比报告
    └── PERFORMANCE_MONITOR_TEST_REPORT.md # Taskbar Performance Monitor 性能测试与 30 分钟长稳验证报告
```

---

## 从源码构建与测试

前置环境：Windows 11 x64 + .NET 8 SDK（或 Visual Studio 2022 17.8+）。

```powershell
# 1. 一键生成单文件 MinimalAD.exe（内置 Windows Service 载荷，首次双击自动 UAC 提权安装并注册服务）
.\installer\Build-SingleExe.ps1
# 生成路径：dist\MinimalAD.exe（约 2 MB）；若该文件正被占用，新版本仅位于 dist\standalone\MinimalAD.exe

# 2. 构建完整解决方案与单元测试
dotnet build MinimalAD.sln -c Release
dotnet test tests\MinimalAD.Tests\MinimalAD.Tests.csproj -c Release

# 3. 命令行参数（dist\MinimalAD.exe）
.\dist\MinimalAD.exe                     # 首次运行自动安装并注册 MinimalADService，随后打开 WPF 主界面与托盘
.\dist\MinimalAD.exe --minimized         # 静默最小化到系统托盘
.\dist\MinimalAD.exe --no-auto-install   # 跳过首次自动服务安装，以独立模式打开
.\dist\MinimalAD.exe --install-service-only   # 安装或更新程序与后台服务后退出（须在管理员终端中运行）
.\dist\MinimalAD.exe --uninstall         # 完整卸载服务、开机启动项与程序文件（自动申请 UAC 提权）
.\dist\MinimalAD.exe --uninstall --purge-data   # 卸载并删除配置、特征库和隔离区

# 4. 运行自检与基准
.\dist\setup\MinimalAD.Setup.exe audit
.\dist\setup\MinimalAD.Setup.exe eicar-test
.\dist\setup\MinimalAD.Setup.exe benchmark
.\dist\setup\MinimalAD.Setup.exe perf-benchmark --seconds 60   # 性能监控模块 CPU/内存/句柄/真实指标基准测试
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
