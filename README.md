# MinimalAD — Windows 11 轻量级开发者防病毒软件

**MinimalAD** 是一款使用 **C# + .NET 8 + WPF + Windows Service** 开发的 Windows 11 Pro x64 极简轻量级防病毒软件，专为 **Visual Studio、MSBuild、.NET** 等软件开发工作流优化设计。

- **零膨胀**：无广告、无浏览器插件、无 VPN、无弹窗推广。
- **极低开销**：实测后台服务稳态空闲 CPU **`0.0000%`**（目标 `< 0.1%`），私有内存 **`9.51 MB`**，全套发行包仅 **`4.37 MB`**。
- **开发者友好**：内置未变化文件扫描缓存（`6.9x` 提速）与可信开发目录构建产物智能过滤（自动跳过 `bin/`、`obj/`、`.vs/`、`.git/`、`.pdb`、`.ilk`、`.nupkg` 等编译中间文件）。
- **真实防病毒引擎**：支持集成官方 **Cisco Talos ClamAV Windows x64**（`clamscan.exe` / `freshclam.exe`，按需调用零常驻内存）并内置高性能 **ClamAV 兼容格式引擎**（`.hsb` SHA-256、`.hdb` MD5、`.ndb` Hex 字节模式、`.cvd`/`.cld` 容器解析）。
- **严格合规、绝不伪造 WSC 状态**：内置只读 Windows Security Center 合规审计器，明确报告微软 MVI / ELAM / AM-PPL 官方门槛，绝不使用未公开接口或非法篡改 Microsoft Defender。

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
│   ├── MinimalAD.Core/                  # 核心引擎、特征库解析与更新、扫描缓存、开发目录过滤、隔离区、只读 WSC 审计
│   ├── MinimalAD.Service/               # Windows Service 后台服务 (MinimalADService) + Named Pipe IPC
│   ├── MinimalAD.UI/                    # WPF 图形界面 + 系统托盘图标 (NotifyIcon)
│   └── MinimalAD.Installer/             # 安装程序 / 卸载程序 / WSC 审计 / EICAR 测试 / 性能基准工具 (MinimalAD.Setup.exe)
├── installer/
│   ├── Install-MinimalAD.ps1            # 一键构建与安装脚本（支持可选集成官方 ClamAV x64 ZIP）
│   ├── Uninstall-MinimalAD.ps1          # 完整清理卸载与 Defender 复核脚本
│   └── MinimalAD.wxs                    # WiX Toolset v4 MSI 安装包定义文件
├── tests/
│   └── MinimalAD.Tests/                 # xUnit 自动化单元与集成测试
└── docs/
    ├── WSC_INTEGRATION_RESEARCH.md      # 微软 WSC / MVI / ELAM / AM-PPL 官方机制与技术阻碍报告
    └── ACCEPTANCE_TEST_REPORT.md        # 验收测试与 CPU/内存/磁盘对比报告
```

---

## 快速构建与测试

前置环境：Windows 11 Pro x64 + .NET 8 SDK（或 Visual Studio 2022 17.8+）。

```powershell
# 1. 一键生成单文件 MinimalAD.exe（内置 Windows Service 载荷，首次双击自动 UAC 提权安装并注册服务）
.\installer\Build-SingleExe.ps1
# 生成路径：dist\MinimalAD.exe（约 1.61 MB）

# 2. 构建完整解决方案与单元测试
dotnet build MinimalAD.sln -c Release
dotnet test tests\MinimalAD.Tests\MinimalAD.Tests.csproj -c Release

# 3. 命令行参数（dist\MinimalAD.exe）
.\dist\MinimalAD.exe                     # 首次运行自动安装并注册 MinimalADService，随后打开 WPF 主界面与托盘
.\dist\MinimalAD.exe --minimized         # 静默最小化到系统托盘
.\dist\MinimalAD.exe --no-auto-install   # 跳过首次自动服务安装，以独立模式打开
.\dist\MinimalAD.exe --uninstall         # 完整卸载服务、开机启动项与程序文件（自动申请 UAC 提权）

# 4. 运行自检与基准
.\dist\setup\MinimalAD.Setup.exe audit
.\dist\setup\MinimalAD.Setup.exe eicar-test
.\dist\setup\MinimalAD.Setup.exe benchmark
```

### 可选：使用 WiX v4 构建 `.msi` 安装包

```powershell
wix build installer\MinimalAD.wxs -arch x64 -d ServiceDir=dist\service -d UiDir=dist\ui -o dist\MinimalAD-1.0.0-x64.msi
```
