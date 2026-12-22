# Windows Security Center (WSC) 官方集成与签名要求技术研究报告

## 1. 研究目标与合规红线

本项目 **MinimalAD** 的核心目标之一，是研究并评估通过**微软正式支持的第三方防病毒集成机制**，使 Windows 11 Pro x64 系统中的 Microsoft Defender 自动退出 Active Mode 并进入 **Disabled Mode**。

本研究严格遵循以下安全与合规原则：
- **不伪造安全状态**：绝不向 `root\SecurityCenter2` 注入虚假状态，绝不谎报实时保护或病毒库状态。
- **不使用未公开接口绕过安全机制**：绝不使用逆向得到的未公开 WSC COM 写入接口、PPL 进程注入（如 `defendnot` 类 PoC）、或修改注册表/组策略强行关闭 Defender。
- **如实报告技术阻碍**：若无法满足微软官方准入、签名或架构条件，明确说明具体技术门槛及官方依据。

---

## 2. Microsoft Defender 自动进入 Disabled Mode 的官方机制

根据微软官方文档 *Microsoft Defender Antivirus compatibility with other security products*：

1. **核心仲裁者：Windows Security Center 服务 (`wscsvc`)**
   - 在非 Microsoft Defender for Endpoint (MDE) 托管的 Windows 11 Pro 设备上，当**受信任且合规的第三方防病毒产品**通过官方 WSC 机制注册为“实时保护已开启且特征库最新”时，`wscsvc` 会通知系统将 Microsoft Defender 自动切换为 **Disabled Mode**（若设备已加入 MDE 或启用 Smart App Control，则可能进入 **Passive Mode**）。
   - `wscsvc` 服务必须持续运行；若第三方防病毒停止心跳、状态过期或被卸载，WSC 会自动将 Microsoft Defender 恢复为 **Active Mode (`Normal`)**。

2. **公开 Windows SDK 与私有 WSC Provider SDK 的边界**
   - 公开的 Windows SDK（`wscapi.h` / `wscapi.dll`）**仅暴露只读查询 API**：
     - `WscGetSecurityProviderHealth`
     - `WscRegisterForChanges` / `WscUnRegisterChanges`
     - `IWSCProductList` / `IWscProduct`（只读枚举已注册产品）
   - **用于向 WSC 注册第三方防病毒产品及上报实时状态的写入接口**（例如 WSC Provider SDK / `IWscAVStatus` 等 COM 接口）**并未对公众开放**，仅由微软在签署保密协议（NDA）后定向分发给 **Microsoft Virus Initiative (MVI)** 正式成员。

---

## 3. 微软官方强制性技术与签名门槛（四大阻碍）

即便开发者在本地完成了完整的防病毒引擎与 Windows Service，想要在 Windows 11 Pro x64 上通过官方机制合法触发 Microsoft Defender 进入 Disabled Mode，必须同时满足以下 4 项微软硬性要求：

### 阻碍 1：Microsoft Virus Initiative (MVI) 商业资格与 NDA
- **官方要求**：必须申请并获批加入 **Microsoft Virus Initiative (MVI / MVI 3.0)**，签署微软 NDA 与 MVI 许可协议。
- **准入门槛**：
  - 需拥有面向市场公开发布的商业级实时反恶意软件产品，并承担长期 Windows 版本兼容性与安全部署（Safe Deployment Practices, SDP）责任。
  - **独立第三方实验室年度测评认证**（近 12 个月内有效，且每年续证），例如：
    - AV-TEST Real-World Protection（最低 97% 检出率）
    - AV-Comparatives Real-World / Malware Protection 认证
    - SE Labs Endpoint Security **AAA** 评级
    - MRG Effitas Level 2 / AVLab / SKD Labs 等微软认可机构
- **当前阻碍**：个人/独立开源项目无法取得 MVI 成员资格，因此无法合法获取官方 WSC Provider SDK 头文件、接口契约与文档。

### 阻碍 2：Protected Process Light (`AM-PPL` / `PsProtectedSignerAntimalware-Light`) 强制校验
- **官方要求**：自 Windows 10 1803 起并在 Windows 11 上严格强制执行，`wscsvc` 在接受第三方防病毒注册时，强制验证调用进程必须以 **Protected Process Light — Antimalware-Light (`SERVICE_LAUNCH_PROTECTED_ANTIMALWARE_LIGHT`)** 保护级别运行。
- **关键事实**：
  - 普通 `LocalSystem` 或 `Administrator` 权限的 Windows Service **无法**满足此校验。
  - 自签名证书、普通商业代码签名证书、甚至普通商业 EV 代码签名证书**均无法**直接以 `AM-PPL` 启动服务。
  - （注：在本机 Windows 11 Pro Build 26200 实测中，尝试以普通用户态进程读取 `MsMpEng.exe` 句柄直接被系统隔离保护，正是 `AM-PPL` 机制生效的直接体现。）

### 阻碍 3：WHQL 签名的 Early Launch Anti-Malware (ELAM) 内核驱动与专用 EKU
- **官方要求**：根据微软文档 *Protecting Anti-Malware Services*，要合法启用 `AM-PPL` 用户态防病毒服务，必须配套开发并部署一个 **ELAM 内核启动驱动**（`.sys`）：
  - ELAM 驱动必须通过微软 Partner Center / WHQL 认证签名，且签名证书必须包含微软专用的 **Early Launch EKU OID：`1.3.6.1.4.1.311.61.4.1`**。
  - ELAM 驱动的资源节必须嵌入 `MicrosoftElamCertificateInfo`（`MSELAMCERTINFOID`）结构，声明对应用户态防病毒服务的签名证书哈希、哈希算法与 EKU，内核代码完整性（CI）据此在启动服务时授予 `AM-PPL` 令牌。
- **当前阻碍**：微软仅向已加入 MVI 的厂商开放 `1.3.6.1.4.1.311.61.4.1` ELAM 签名通道。

### 阻碍 4：AM-PPL 与纯托管 .NET 8 进程的兼容约束
- **官方要求**：处于 `AM-PPL` 保护级别下的进程受严格的代码完整性（CI）约束，进程内加载的每一个 DLL 均需满足与 ELAM 证书策略一致的签名信任链。
- **工程影响**：若未来团队成为 MVI 成员并获得 ELAM/PPL 签名资格，推荐架构为：使用极简原生 C/C++ 编写经微软签名的 AM-PPL 代理服务负责与 `wscsvc` 心跳交互，再通过安全 IPC 与 MinimalAD 的 .NET 8 扫描/UI 组件协同，而不是直接将完整 .NET CLR 托管到 AM-PPL 进程内。

---

## 4. 结论与官方合规替代建议（针对 Visual Studio / MSBuild / .NET 性能）

### 4.1 正式结论
在未加入微软 MVI 计划、未获得 NDA WSC Provider SDK、未取得微软签发的 ELAM 驱动（EKU `1.3.6.1.4.1.311.61.4.1`）及 `AM-PPL` 签名证书的情况下，**MinimalAD 无法通过微软正式支持的第三方防病毒注册机制注册到 Windows Security Center，因此不会、也不能自动触发 Microsoft Defender 进入 Disabled Mode**。

MinimalAD 内置了严格只读的 `WscComplianceInspector`（位于 `MinimalAD.Core/SecurityCenter/WscComplianceInspector.cs`），通过微软公开的 `wscapi.dll!WscGetSecurityProviderHealth` 与 `root\SecurityCenter2` / `MSFT_MpComputerStatus` 实时审计系统状态并透明展示上述 4 项官方阻碍。

### 4.2 微软官方支持、可立即落地的开发构建提速方案
若用户的直接诉求是在**不破坏 Windows 11 安全合规性**的前提下，最大限度降低 Microsoft Defender 对 Visual Studio、MSBuild 与 .NET 构建的性能影响，微软官方提供了两项无需第三方 WSC 接管的原生方案，可与 MinimalAD 互补使用：
1. **Windows 11 Dev Drive + Microsoft Defender Performance Mode（微软官方推荐）**：
   - 在 Windows 11（Build 22621+ / 26200）中创建基于 ReFS 的 **Dev Drive** 存放代码仓库、NuGet 缓存与构建输出；
   - Microsoft Defender 会自动对该卷启用 **Performance Mode（异步扫描模式）**，官方实测可降低 MSBuild / Visual Studio I/O 开销最高约 25%–30%，同时保持实时防护开启与系统完全合规。
2. **Microsoft Defender 官方目录/进程排除项**：
   - 通过管理员 PowerShell (`Add-MpPreference`) 将可信开发目录（如 `obj`、`bin`、`%USERPROFILE%\.nuget\packages`）加入官方受控排除项，并配合 MinimalAD 对 `Downloads`/`Desktop` 等高风险入口目录执行极轻量级扫描与隔离。
