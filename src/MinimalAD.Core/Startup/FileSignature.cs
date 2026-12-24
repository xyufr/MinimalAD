using System.Runtime.InteropServices;
using System.Security.Cryptography.X509Certificates;
using Microsoft.Win32.SafeHandles;

namespace MinimalAD.Core.Startup;

/// <summary>
/// Asks Windows whether a file has a valid signature, either in the file itself or in a Windows catalog, which is
/// how most of Windows is signed. Never goes online, so a certificate revoked recently can still count as valid.
/// </summary>
public static class FileSignature
{
    private static readonly Guid GenericVerifyV2 = new("00AAC56B-CD44-11D0-8CC2-00C04FC295EE");

    private const uint TrustProviderUnknown = 0x800B0001;
    private const uint TrustSubjectFormUnknown = 0x800B0003;
    private const uint TrustNoSignature = 0x800B0100;

    public static (SignatureState State, string? Signer) Check(string path)
    {
        try
        {
            // An unreadable file would otherwise look unsigned.
            using var file = File.OpenHandle(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete);
            if (RandomAccess.GetLength(file) == 0)
            {
                // Windows refuses to hash empty files.
                return (SignatureState.NotSigned, null);
            }
            var (result, signer) = VerifyFile(path);
            if (result is TrustNoSignature or TrustSubjectFormUnknown or TrustProviderUnknown)
            {
                return VerifyCatalog(path, file) ?? (SignatureState.NotSigned, null);
            }
            return result == 0 ? (SignatureState.Valid, signer) : (SignatureState.Invalid, null);
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or NotSupportedException)
        {
            return (SignatureState.NotChecked, null);
        }
    }

    private static unsafe (uint Result, string? Signer) VerifyFile(string path)
    {
        fixed (char* pathPtr = path)
        {
            var info = new WinTrustFileInfo { Size = (uint)sizeof(WinTrustFileInfo), FilePath = pathPtr };
            return Verify(choice: 1, &info);
        }
    }

    /// <summary>Returns null when no catalog lists the file.</summary>
    private static unsafe (SignatureState, string?)? VerifyCatalog(string path, SafeFileHandle file)
    {
        if (!CryptCATAdminAcquireContext2(out nint admin, 0, "SHA256", 0, 0))
        {
            return (SignatureState.NotChecked, null);
        }
        nint catalog = 0;
        try
        {
            uint length = 0;
            CryptCATAdminCalcHashFromFileHandle2(admin, file, ref length, null, 0);
            var hash = new byte[length];
            if (!CryptCATAdminCalcHashFromFileHandle2(admin, file, ref length, hash, 0))
            {
                return (SignatureState.NotChecked, null);
            }
            catalog = CryptCATAdminEnumCatalogFromHash(admin, hash, length, 0, 0);
            if (catalog == 0)
            {
                return null;
            }

            var catalogInfo = new CatalogInfo { Size = (uint)sizeof(CatalogInfo) };
            if (!CryptCATCatalogInfoFromContext(catalog, ref catalogInfo, 0))
            {
                return (SignatureState.NotChecked, null);
            }
            fixed (char* pathPtr = path, tagPtr = Convert.ToHexString(hash))
            fixed (byte* hashPtr = hash)
            {
                var info = new WinTrustCatalogInfo
                {
                    Size = (uint)sizeof(WinTrustCatalogInfo),
                    CatalogPath = catalogInfo.Path,
                    MemberTag = tagPtr,
                    MemberPath = pathPtr,
                    Hash = hashPtr,
                    HashLength = length,
                    CatAdmin = admin
                };
                var (result, signer) = Verify(choice: 2, &info);
                return result == 0 ? (SignatureState.Valid, signer) : (SignatureState.Invalid, null);
            }
        }
        finally
        {
            if (catalog != 0)
            {
                CryptCATAdminReleaseCatalogContext(admin, catalog, 0);
            }
            CryptCATAdminReleaseContext(admin, 0);
        }
    }

    private static unsafe (uint Result, string? Signer) Verify(uint choice, void* subject)
    {
        var data = new WinTrustData
        {
            Size = (uint)sizeof(WinTrustData),
            UiChoice = 2,               // WTD_UI_NONE
            RevocationChecks = 0,       // WTD_REVOKE_NONE
            UnionChoice = choice,
            Subject = subject,
            StateAction = 1,            // WTD_STATEACTION_VERIFY
            ProviderFlags = 0x10 | 0x1000 // WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL
        };
        var action = GenericVerifyV2;
        uint result = WinVerifyTrust(-1, ref action, ref data);
        string? signer = result == 0 ? GetSigner(data.StateData) : null;
        data.StateAction = 2;           // WTD_STATEACTION_CLOSE
        WinVerifyTrust(-1, ref action, ref data);
        return (result, signer);
    }

    private static unsafe string? GetSigner(nint state)
    {
        nint provider = WTHelperProvDataFromStateData(state);
        nint signer = provider == 0 ? 0 : WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        nint cert = signer == 0 ? 0 : WTHelperGetProvCertFromChain(signer, 0);
        if (cert == 0)
        {
            return null;
        }
        // CRYPT_PROVIDER_CERT: DWORD cbStruct, padding, PCCERT_CONTEXT pCert.
        using var certificate = new X509Certificate2(((nint*)cert)[1]);
        return certificate.GetNameInfo(X509NameType.SimpleName, forIssuer: false);
    }

    [StructLayout(LayoutKind.Sequential)]
    private unsafe struct WinTrustFileInfo
    {
        public uint Size;
        public char* FilePath;
        public nint File;
        public nint KnownSubject;
    }

    [StructLayout(LayoutKind.Sequential)]
    private unsafe struct WinTrustCatalogInfo
    {
        public uint Size;
        public uint CatalogVersion;
        public char* CatalogPath;
        public char* MemberTag;
        public char* MemberPath;
        public nint MemberFile;
        public byte* Hash;
        public uint HashLength;
        public nint CatalogContext;
        public nint CatAdmin;
    }

    [StructLayout(LayoutKind.Sequential)]
    private unsafe struct WinTrustData
    {
        public uint Size;
        public nint PolicyCallbackData;
        public nint SipClientData;
        public uint UiChoice;
        public uint RevocationChecks;
        public uint UnionChoice;
        public void* Subject;
        public uint StateAction;
        public nint StateData;
        public nint UrlReference;
        public uint ProviderFlags;
        public uint UiContext;
        public nint SignatureSettings;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private unsafe struct CatalogInfo
    {
        public uint Size;
        public fixed char Path[260];
    }

    [DllImport("wintrust.dll", ExactSpelling = true)]
    private static extern uint WinVerifyTrust(nint window, ref Guid action, ref WinTrustData data);

    [DllImport("wintrust.dll", ExactSpelling = true)]
    private static extern nint WTHelperProvDataFromStateData(nint state);

    [DllImport("wintrust.dll", ExactSpelling = true)]
    private static extern nint WTHelperGetProvSignerFromChain(nint provider, uint signer, [MarshalAs(UnmanagedType.Bool)] bool counterSigner, uint counterSignerIndex);

    [DllImport("wintrust.dll", ExactSpelling = true)]
    private static extern nint WTHelperGetProvCertFromChain(nint signer, uint index);

    [DllImport("wintrust.dll", ExactSpelling = true, CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptCATAdminAcquireContext2(out nint admin, nint subsystem, string hashAlgorithm, nint policy, uint flags);

    [DllImport("wintrust.dll", ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptCATAdminCalcHashFromFileHandle2(nint admin, SafeFileHandle file, ref uint length, byte[]? hash, uint flags);

    [DllImport("wintrust.dll", ExactSpelling = true, SetLastError = true)]
    private static extern nint CryptCATAdminEnumCatalogFromHash(nint admin, byte[] hash, uint length, uint flags, nint previous);

    [DllImport("wintrust.dll", ExactSpelling = true, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptCATCatalogInfoFromContext(nint catalog, ref CatalogInfo info, uint flags);

    [DllImport("wintrust.dll", ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptCATAdminReleaseCatalogContext(nint admin, nint catalog, uint flags);

    [DllImport("wintrust.dll", ExactSpelling = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool CryptCATAdminReleaseContext(nint admin, uint flags);
}
