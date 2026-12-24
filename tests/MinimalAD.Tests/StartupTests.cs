using Microsoft.Win32;
using MinimalAD.Core.Startup;
using Xunit;

namespace MinimalAD.Tests;

public sealed class StartupTests
{
    private static readonly string System32 = Environment.SystemDirectory;
    private static readonly DateTimeOffset Now = new(2026, 1, 1, 0, 0, 0, TimeSpan.Zero);

    private static StartupCommand Command(params string[] existing)
    {
        var files = new HashSet<string>(existing, StringComparer.OrdinalIgnoreCase);
        return new StartupCommand(files.Contains, name =>
        {
            string path = $@"{System32}\{(Path.HasExtension(name) ? name : name + ".exe")}";
            return files.Contains(path) ? path : null;
        });
    }

    [Theory]
    [InlineData(@"""C:\My App\a.exe"" --min", @"C:\My App\a.exe", "--min")]
    [InlineData(@"""C:\My App\a.exe""", @"C:\My App\a.exe", "")]
    [InlineData(@"""C:\My App\a.exe", @"C:\My App\a.exe", "")]
    [InlineData(@"C:\App\a.exe /x ""b c""", @"C:\App\a.exe", @"/x ""b c""")]
    [InlineData(@"C:\My App\a.exe -Auto start.exe", @"C:\My App\a.exe", "-Auto start.exe")]
    [InlineData(@"C:\My App\a.exe.old\b.exe", @"C:\My App\a.exe.old\b.exe", "")]
    [InlineData("rundll32.exe a.dll,Go", "rundll32.exe", "a.dll,Go")]
    [InlineData("tool -x", "tool", "-x")]
    [InlineData("tool", "tool", "")]
    [InlineData("", "", "")]
    public void Split_WithoutExistingFiles_GoesByQuotesAndExtension(string command, string program, string arguments) =>
        Assert.Equal((program, arguments), Command().Split(command));

    [Fact]
    public void Split_UnquotedPathWithSpaces_TakesFirstExistingFile()
    {
        const string command = @"C:\Program Files\App\Docker Desktop.exe -Autostart";
        Assert.Equal((@"C:\Program Files\App\Docker Desktop.exe", "-Autostart"),
            Command(@"C:\Program Files\App\Docker Desktop.exe").Split(command));
        // Windows would start this one, so it must be the one shown.
        Assert.Equal(@"C:\Program.exe",
            Command(@"C:\Program.exe", @"C:\Program Files\App\Docker Desktop.exe").Resolve(command).FilePath);
    }

    [Fact]
    public void Resolve_ExpandsVariablesAndFindsProgramsByName()
    {
        string notepad = $@"{System32}\notepad.exe";
        Assert.Equal(notepad, Command(notepad).Resolve(@"%windir%\system32\notepad.exe").FilePath, ignoreCase: true);
        Assert.Equal(notepad, Command(notepad).Resolve("notepad").FilePath);
        Assert.Null(Command().Resolve("no-such-tool --x").FilePath);
        Assert.Null(Command().Resolve(@"folder\relative.exe").FilePath);
    }

    [Theory]
    [InlineData(@"C:\Lib\a.dll,Go", @"C:\Lib\a.dll")]
    [InlineData(@"""C:\My Lib\a.dll"",Go", @"C:\My Lib\a.dll")]
    [InlineData(@"""C:\My Lib\a.dll,Go""", @"C:\My Lib\a.dll")]
    [InlineData(@"/d C:\Lib\a.dll,Go", @"C:\Lib\a.dll")]
    public void Resolve_Rundll32_ShowsTheLibrary(string arguments, string library)
    {
        string host = $@"{System32}\rundll32.exe";
        Assert.Equal(new StartupTarget(library), Command(host).Resolve(host, arguments));
    }

    [Fact]
    public void Resolve_Rundll32WithCode_IsNotShownAsLibrary()
    {
        string host = $@"{System32}\rundll32.exe";
        Assert.Equal(new StartupTarget(host, RunsCommand: true),
            Command(host).Resolve(host, @"javascript:""\..\mshtml,RunHTMLApplication"""));
    }

    [Theory]
    [InlineData(@"-NoProfile -File ""C:\My Scripts\a.ps1"" -x", @"C:\My Scripts\a.ps1")]
    [InlineData(@"-File C:\Scripts\a.ps1", @"C:\Scripts\a.ps1")]
    [InlineData("-enc AAAA", null)]
    [InlineData("-File a.ps1", null)]
    [InlineData(@"C:\a.ps1 C:\b.ps1", null)]
    public void Resolve_ScriptHost_ShowsTheScriptOnlyWhenCertain(string arguments, string? script)
    {
        const string host = @"C:\Tools\powershell.exe";
        Assert.Equal(new StartupTarget(script ?? host, RunsCommand: true), Command(host).Resolve(host, arguments));
    }

    [Theory]
    [InlineData(@"\\server\share\a.exe", true)]
    [InlineData("//server/share/a.exe", true)]
    [InlineData(@"\\?\UNC\server\share\a.exe", true)]
    [InlineData(@"\\?\C:\a.exe", false)]
    [InlineData(@"C:\a.exe", false)]
    public void IsNetworkPath_Works(string path, bool expected) =>
        Assert.Equal(expected, StartupCommand.IsNetworkPath(path));

    [Fact]
    public void Resolve_NetworkPath_IsNeverProbed()
    {
        var command = new StartupCommand(_ => throw new InvalidOperationException("probed"), _ => null);
        Assert.Equal(@"\\server\share\a.exe", command.Resolve(@"\\server\share\a.exe -x").FilePath);
    }

    [Theory]
    [InlineData(new byte[] { 2, 0, 0 }, StartupState.Enabled)]
    [InlineData(new byte[] { 6, 0, 0 }, StartupState.Enabled)]
    [InlineData(new byte[] { 3, 0, 0 }, StartupState.Disabled)]
    [InlineData(new byte[] { 7, 0, 0 }, StartupState.Disabled)]
    [InlineData(new byte[0], StartupState.Unknown)]
    [InlineData("text", StartupState.Unknown)]
    [InlineData(null, StartupState.Enabled)]
    public void ParseApproval_ReadsTaskManagerSwitch(object? value, StartupState expected) =>
        Assert.Equal(expected, StartupInventory.ParseApproval(value));

    [Fact]
    public void IsInTempFolder_Works()
    {
        Assert.True(StartupInventory.IsInTempFolder(Path.Combine(Path.GetTempPath(), "a.exe")));
        Assert.True(StartupInventory.IsInTempFolder(@"C:\Users\Someone\AppData\Local\Temp\x\a.exe"));
        Assert.False(StartupInventory.IsInTempFolder(@"C:\Program Files\Temperature\a.exe"));
    }

    private static string TaskXml(string triggers, string actions) => $"""
        <?xml version="1.0" encoding="UTF-16"?>
        <Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
          <Triggers>{triggers}</Triggers>
          <Actions Context="Author">{actions}</Actions>
        </Task>
        """;

    private const string Exec = @"<Exec><Command>C:\a.exe</Command><Arguments>-x</Arguments></Exec>";

    [Fact]
    public void TaskXml_ReadsProgramAndComActions()
    {
        var task = StartupTaskXml.Parse(
            TaskXml("<LogonTrigger/>", Exec + "<ComHandler><ClassId>{0}</ClassId></ComHandler>"), Now)!;
        Assert.Equal(new[] { new StartupTaskAction(@"C:\a.exe", "-x", null), new StartupTaskAction(null, "", "{0}") }, task.Actions);
    }

    [Theory]
    [InlineData("<LogonTrigger/>", false, true)]
    [InlineData("<BootTrigger/>", true, true)]
    [InlineData("<LogonTrigger><Enabled>false</Enabled></LogonTrigger>", false, false)]
    [InlineData("<LogonTrigger/><BootTrigger><Enabled>false</Enabled></BootTrigger>", false, true)]
    [InlineData("<LogonTrigger><EndBoundary>2020-01-01T00:00:00</EndBoundary></LogonTrigger>", false, false)]
    [InlineData("<LogonTrigger><EndBoundary>2032-01-01T00:00:00</EndBoundary></LogonTrigger>", false, true)]
    public void TaskXml_ReadsTriggers(string triggers, bool atBoot, bool enabled)
    {
        var task = StartupTaskXml.Parse(TaskXml(triggers, Exec), Now)!;
        Assert.Equal((atBoot, enabled), (task.AtBoot, task.Enabled));
    }

    [Fact]
    public void TaskXml_IgnoresOtherTriggers() =>
        Assert.Null(StartupTaskXml.Parse(TaskXml("<CalendarTrigger/>", Exec), Now));

    [Fact]
    public void Signature_RecognizesCatalogSignedUnsignedAndUnreadableFiles()
    {
        // cmd.exe is signed through a Windows catalog, not in the file.
        var (state, signer) = FileSignature.Check($@"{System32}\cmd.exe");
        Assert.Equal(SignatureState.Valid, state);
        Assert.StartsWith("Microsoft Windows", signer);

        string file = Path.GetTempFileName();
        try
        {
            Assert.Equal(SignatureState.NotSigned, FileSignature.Check(file).State);
            File.WriteAllText(file, "not signed");
            Assert.Equal(SignatureState.NotSigned, FileSignature.Check(file).State);
            using var locked = new FileStream(file, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
            Assert.Equal(SignatureState.NotChecked, FileSignature.Check(file).State);
        }
        finally
        {
            File.Delete(file);
        }
    }

    [Fact]
    public void Signature_DetectsChangedFile()
    {
        // This .NET library is signed in the file itself.
        string source = typeof(object).Assembly.Location;
        Assert.Equal(SignatureState.Valid, FileSignature.Check(source).State);

        string copy = Path.Combine(Path.GetTempPath(), $"{Guid.NewGuid():N}.dll");
        try
        {
            byte[] data = File.ReadAllBytes(source);
            data[data.Length / 2] ^= 0xFF;
            File.WriteAllBytes(copy, data);
            Assert.Equal(SignatureState.Invalid, FileSignature.Check(copy).State);
        }
        finally
        {
            File.Delete(copy);
        }
    }

    [Fact]
    public void IsWindowsTask_NeedsWindowsFolderValidSignatureAndNoNotes()
    {
        var item = new StartupItem("a", StartupSource.TaskAtLogon, @"\Microsoft\Windows\X\a", "a.exe", @"C:\a.exe",
            StartupState.Enabled, SignatureState.Valid, "Microsoft Windows", StartupNotes.None);
        Assert.True(item.IsWindowsTask);
        Assert.False((item with { Location = @"\a" }).IsWindowsTask);
        Assert.False((item with { Source = StartupSource.RunAllUsers }).IsWindowsTask);
        Assert.False((item with { Signature = SignatureState.NotSigned }).IsWindowsTask);
        Assert.False((item with { Publisher = "Other" }).IsWindowsTask);
        Assert.False((item with { Notes = StartupNotes.RunsCommand }).IsWindowsTask);
    }

    [Theory]
    [InlineData(null, false, 3)]
    [InlineData(null, true, 2)]
    [InlineData(new byte[] { 6, 0, 0 }, false, 7)]
    [InlineData(new byte[] { 7, 0, 0 }, true, 6)]
    [InlineData(new byte[] { 3, 0, 0 }, false, 3)]
    public void CreateApproval_ChangesOnlyTheSwitchBit(byte[]? previous, bool enabled, byte first)
    {
        var time = Now.UtcDateTime;
        byte[] data = StartupSwitch.CreateApproval(previous, enabled, time);
        Assert.Equal(12, data.Length);
        Assert.Equal(first, data[0]);
        Assert.Equal(enabled ? 0 : time.ToFileTimeUtc(), BitConverter.ToInt64(data, 4));
    }

    [Fact]
    public void WriteApproval_IsReadBackAsWritten()
    {
        string path = $@"Software\MinimalAD.Tests.{Guid.NewGuid():N}";
        try
        {
            using var key = Registry.CurrentUser.CreateSubKey(path);
            StartupSwitch.WriteApproval(key, "a", enabled: false);
            Assert.Equal(StartupState.Disabled, StartupInventory.ParseApproval(key.GetValue("a")));
            StartupSwitch.WriteApproval(key, "a", enabled: true);
            Assert.Equal(StartupState.Enabled, StartupInventory.ParseApproval(key.GetValue("a")));
        }
        finally
        {
            Registry.CurrentUser.DeleteSubKeyTree(path, throwOnMissingSubKey: false);
        }
    }

    [Theory]
    [InlineData(@"\Folder\My task 启动")]
    [InlineData("--uninstall")]
    [InlineData("a\" --purge-data \"")]
    public void SwitchArguments_RoundTripWithoutExposingTheName(string name)
    {
        var item = new StartupSwitch(StartupSwitchKind.Task, name);
        string[] args = item.ToArguments(enabled: false);
        Assert.DoesNotContain(args, a => a.Contains(name));
        Assert.Equal((item, false), StartupSwitch.FromArguments(args));
    }

    [Theory]
    [InlineData("--startup-switch", "Task", "YQ==")]
    [InlineData("--startup-switch", "Task", "YQ==", "maybe")]
    [InlineData("--startup-switch", "99", "YQ==", "on")]
    [InlineData("--startup-switch", "Task", "not base64", "on")]
    [InlineData("--startup-switch", "Task", "", "on")]
    public void SwitchArguments_RejectInvalidInput(params string[] args) =>
        Assert.Null(StartupSwitch.FromArguments(args));

    [Fact]
    public void CanSwitch_ExcludesWindowsTasksAndUnknownState()
    {
        var item = new StartupItem("a", StartupSource.TaskAtLogon, @"\a", "a.exe", @"C:\a.exe", StartupState.Enabled,
            SignatureState.Valid, "Microsoft Windows", StartupNotes.None, new StartupSwitch(StartupSwitchKind.Task, @"\a"));
        Assert.True(item.CanSwitch);
        Assert.False((item with { Location = @"\Microsoft\Windows\a" }).CanSwitch);
        Assert.False((item with { State = StartupState.Unknown }).CanSwitch);
        Assert.False((item with { Switch = null }).CanSwitch);
    }

    [Fact]
    public async Task Read_ReportsAnItemWithoutFileAsUnknown()
    {
        var report = await StartupInventory.ReadAsync();
        Assert.All(report.Items.Where(i => i.FilePath is null), i => Assert.True(i.Notes.HasFlag(StartupNotes.FileUnknown)));
    }
}
