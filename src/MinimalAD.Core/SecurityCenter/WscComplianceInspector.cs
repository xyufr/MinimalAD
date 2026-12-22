using System.Management;
using System.Runtime.InteropServices;
using System.Security.Cryptography.X509Certificates;

namespace MinimalAD.Core.SecurityCenter;

public sealed record WscProviderEntry(
    string DisplayName,
    uint RawProductState,
    string ProductStateHex,
    bool RealTimeEnabled,
    bool SignaturesUpToDate,
    string SignedExecutablePath);

public sealed record DefenderStatusInfo(
    bool QuerySucceeded,
    string RunningMode,
    bool AntivirusEnabled,
    bool RealTimeProtectionEnabled,
    string SignatureVersion,
    string? ErrorMessage);

public sealed record WscTechnicalBlocker(
    string Requirement,
    string CurrentStatus,
    bool IsMet,
    string OfficialMicrosoftDetail);

public sealed record WscComplianceReport(
    DateTimeOffset CapturedUtc,
    string WscAntivirusHealth,
    bool IsCurrentProcessAmPpl,
    string CurrentProtectionLevel,
    bool IsBinaryAuthenticodeSigned,
    IReadOnlyList<WscProviderEntry> RegisteredProviders,
    DefenderStatusInfo DefenderStatus,
    bool CanLegallyRegisterWithWsc,
    string SummaryConclusion,
    IReadOnlyList<WscTechnicalBlocker> TechnicalBlockers);

/// <summary>
/// Strictly read-only inspector using Microsoft's officially documented APIs:
/// - wscapi.dll!WscGetSecurityProviderHealth
/// - WMI root\SecurityCenter2 (AntivirusProduct)
/// - WMI root\Microsoft\Windows\Defender (MSFT_MpComputerStatus)
/// - kernel32.dll!GetProcessInformation (ProcessProtectionLevelInfo)
///
/// Never spoofs security status, never invokes undocumented WSC write interfaces,
/// and never disables Microsoft Defender via registry or policy tampering.
/// </summary>
public static class WscComplianceInspector
{
    private const uint WSC_SECURITY_PROVIDER_ANTIVIRUS = 0x04;
    private const int ProcessProtectionLevelInfo = 11;
    private const uint PROTECTION_LEVEL_ANTIMALWARE_LIGHT = 0x00000031;

    [DllImport("wscapi.dll", ExactSpelling = true)]
    private static extern int WscGetSecurityProviderHealth(uint providers, out int health);

    [StructLayout(LayoutKind.Sequential)]
    private struct PROCESS_PROTECTION_LEVEL_INFORMATION
    {
        public uint ProtectionLevel;
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr GetCurrentProcess();

    [DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool GetProcessInformation(
        IntPtr hProcess,
        int processInformationClass,
        out PROCESS_PROTECTION_LEVEL_INFORMATION processInformation,
        uint processInformationSize);

    public static WscComplianceReport Inspect()
    {
        string healthText = QueryWscHealth();
        var providers = QuerySecurityCenterProviders();
        var defender = QueryDefenderStatus();
        var (isAmPpl, pplName) = QueryCurrentProcessPpl();
        bool isSigned = CheckBinaryAuthenticode(Environment.ProcessPath);

        var blockers = new List<WscTechnicalBlocker>
        {
            new(
                "Microsoft Virus Initiative (MVI) Membership & NDA",
                "Not enrolled (Independent / Open-Source Development)",
                false,
                "Microsoft restricts the WSC Provider Registration SDK (write APIs such as IWscAVStatus) exclusively to vetted MVI commercial AV vendors under NDA who hold current annual certifications from approved labs (AV-TEST >= 97%, AV-Comparatives, SE Labs AAA, etc.). Public Windows SDK wscapi.h only exposes read-only query APIs."),
            new(
                "Protected Process Light (AM-PPL / PsProtectedSignerAntimalware-Light)",
                isAmPpl ? "Running as AM-PPL" : $"Not AM-PPL ({pplName})",
                isAmPpl,
                "Since Windows 10 1803 and strictly enforced on Windows 11, wscsvc requires third-party AV registration callers to run inside an Antimalware-Light PPL process. Standard Administrator or SYSTEM services, self-signed binaries, and standard EV-signed binaries are rejected."),
            new(
                "WHQL-Signed ELAM Kernel Driver (EKU 1.3.6.1.4.1.311.61.4.1)",
                "No Microsoft-signed ELAM driver present",
                false,
                "To launch a user-mode service with SERVICE_LAUNCH_PROTECTED_ANTIMALWARE_LIGHT, Windows requires a Microsoft-signed Early Launch Anti-Malware (ELAM) boot driver carrying OID 1.3.6.1.4.1.311.61.4.1 and an embedded MSELAMCERTINFOID resource declaring the user-mode service signer certificate."),
            new(
                "Authenticode Trusted Signing & PPL Native Host Constraint",
                isSigned ? "Signed binary detected (requires Microsoft AM-PPL EKU)" : "Unsigned development build",
                false,
                "AM-PPL enforces Code Integrity (CI) restricting loaded DLLs to properly signed modules matching the ELAM certificate policy; managed .NET 8 runtimes require a specially signed native PPL shim or Microsoft-authorized signing chain."),
            new(
                "Compliance Policy (Zero Spoofing / No Undocumented Bypass)",
                "Enforced — MinimalAD refuses to forge WSC state or tamper with Defender",
                true,
                "MinimalAD strictly adheres to documented Windows security contracts and does not inject into PPL processes, call undocumented COM interfaces, or modify Defender registry keys.")
        };

        bool canLegallyRegister = isAmPpl && blockers.Take(4).All(b => b.IsMet);
        string summary = canLegallyRegister
            ? "All official Microsoft WSC / MVI / AM-PPL prerequisites are satisfied."
            : "Technical Blocker Confirmed: MinimalAD cannot legally register with Windows Security Center (WSC) without Microsoft Virus Initiative (MVI) membership, the NDA-restricted WSC Provider SDK, a Microsoft-signed ELAM driver (EKU 1.3.6.1.4.1.311.61.4.1), and an AM-PPL signed service binary. Consequently, Microsoft Defender will remain in its current mode rather than automatically entering Disabled Mode.";

        return new WscComplianceReport(
            DateTimeOffset.UtcNow,
            healthText,
            isAmPpl,
            pplName,
            isSigned,
            providers,
            defender,
            canLegallyRegister,
            summary,
            blockers);
    }

    private static string QueryWscHealth()
    {
        try
        {
            int hr = WscGetSecurityProviderHealth(WSC_SECURITY_PROVIDER_ANTIVIRUS, out int health);
            if (hr != 0)
            {
                return $"Unavailable (HRESULT 0x{hr:X8})";
            }

            return health switch
            {
                0 => "Good (Up-to-date and active)",
                1 => "NotMonitored",
                2 => "Poor (Out-of-date or disabled)",
                3 => "Snooze",
                _ => $"Unknown ({health})"
            };
        }
        catch (Exception ex)
        {
            return $"Query error: {ex.Message}";
        }
    }

    private static IReadOnlyList<WscProviderEntry> QuerySecurityCenterProviders()
    {
        var list = new List<WscProviderEntry>();
        try
        {
            using var searcher = new ManagementObjectSearcher(
                @"root\SecurityCenter2",
                "SELECT displayName, productState, pathToSignedProductExe FROM AntivirusProduct");

            foreach (ManagementObject obj in searcher.Get())
            {
                string name = obj["displayName"]?.ToString() ?? "Unknown";
                uint state = obj["productState"] is not null ? Convert.ToUInt32(obj["productState"]) : 0;
                string exePath = obj["pathToSignedProductExe"]?.ToString() ?? string.Empty;

                // Official WSC productState bitmask layout:
                // Byte 2 (bits 12..15): 0x10 = ON / Active, 0x00/0x01 = OFF/Snoozed
                // Byte 0 (bits 0..7): 0x00 = Up to date, 0x10 = Out of date
                uint scannerState = (state >> 12) & 0x0F;
                uint definitionState = (state >> 4) & 0x0F;

                bool realTimeOn = scannerState == 0x1;
                bool upToDate = definitionState == 0x0;

                list.Add(new WscProviderEntry(
                    name,
                    state,
                    $"0x{state:X6}",
                    realTimeOn,
                    upToDate,
                    exePath));
            }
        }
        catch (Exception ex)
        {
            list.Add(new WscProviderEntry(
                $"WMI Query Restricted ({ex.Message})",
                0,
                "0x000000",
                false,
                false,
                string.Empty));
        }

        return list;
    }

    private static DefenderStatusInfo QueryDefenderStatus()
    {
        try
        {
            using var searcher = new ManagementObjectSearcher(
                @"root\Microsoft\Windows\Defender",
                "SELECT AMRunningMode, AntivirusEnabled, RealTimeProtectionEnabled, AntivirusSignatureVersion FROM MSFT_MpComputerStatus");

            foreach (ManagementObject obj in searcher.Get())
            {
                string mode = obj["AMRunningMode"]?.ToString() ?? "Unknown";
                bool avEnabled = obj["AntivirusEnabled"] is bool b1 && b1;
                bool rtpEnabled = obj["RealTimeProtectionEnabled"] is bool b2 && b2;
                string sigVer = obj["AntivirusSignatureVersion"]?.ToString() ?? "Unknown";
                return new DefenderStatusInfo(true, mode, avEnabled, rtpEnabled, sigVer, null);
            }

            return new DefenderStatusInfo(false, "Not Found", false, false, "N/A", "No MSFT_MpComputerStatus instance returned.");
        }
        catch (Exception ex)
        {
            return new DefenderStatusInfo(false, "Unavailable", false, false, "N/A", ex.Message);
        }
    }

    private static (bool IsAmPpl, string Label) QueryCurrentProcessPpl()
    {
        try
        {
            if (GetProcessInformation(
                    GetCurrentProcess(),
                    ProcessProtectionLevelInfo,
                    out var info,
                    (uint)Marshal.SizeOf<PROCESS_PROTECTION_LEVEL_INFORMATION>()))
            {
                if (info.ProtectionLevel == PROTECTION_LEVEL_ANTIMALWARE_LIGHT)
                {
                    return (true, "PROTECTION_LEVEL_ANTIMALWARE_LIGHT (0x31)");
                }
                if (info.ProtectionLevel == 0x00000008 || info.ProtectionLevel == 0xFFFFFFFF)
                {
                    return (false, "PROTECTION_LEVEL_NONE");
                }
                return (false, $"0x{info.ProtectionLevel:X8}");
            }
        }
        catch
        {
            // Ignore on restricted environments
        }

        return (false, "Standard Unprotected User-Mode Process");
    }

    private static bool CheckBinaryAuthenticode(string? filePath)
    {
        if (string.IsNullOrWhiteSpace(filePath) || !File.Exists(filePath))
        {
            return false;
        }

        try
        {
#pragma warning disable SYSLIB0057
            using var cert = X509Certificate.CreateFromSignedFile(filePath);
#pragma warning restore SYSLIB0057
            return cert is not null && !string.IsNullOrWhiteSpace(cert.Subject);
        }
        catch
        {
            return false;
        }
    }
}
