using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.IO.Pipes;
using System.Security.Principal;
using System.Text.Json;
using MinimalAD.Core.Cleanup;

namespace MinimalAD.UI.Services;

/// <summary>
/// Scans or cleans categories in the background. Categories of the whole PC are handled by an elevated copy of the
/// program, which reports back through a pipe and stops when this process cancels or ends.
/// </summary>
public static class SystemCleaner
{
    private const int ErrorCancelled = 1223;
    private const int ConnectTimeout = 15000;

    private sealed record Message(CleanupResult Result, bool Final);

    /// <summary>
    /// Scans without administrator rights unless <paramref name="elevate"/> is set. When approval is declined, nothing
    /// else is done either, and only the declined categories are returned.
    /// </summary>
    public static Task<IReadOnlyList<CleanupResult>> RunAsync(bool delete, bool elevate, IReadOnlyCollection<CleanupCategory> categories,
        Action<CleanupResult> progress, CancellationToken token) => Task.Run<IReadOnlyList<CleanupResult>>(async () =>
    {
        var results = new List<CleanupResult>();
        var system = elevate && !Environment.IsPrivilegedProcess ? categories.Where(CleanupCatalog.NeedsAdmin).ToList() : [];
        if (system.Count > 0)
        {
            results.AddRange(await RunElevatedAsync(new CleanupRequest(delete, Guid.NewGuid(), system), progress, token));
            if (results.Exists(r => r.Status == CleanupStatus.Declined))
            {
                return results;
            }
        }
        foreach (var category in categories.Except(system))
        {
            progress(new CleanupResult(category));
            results.Add(Run(delete, category, progress, token));
        }
        return results;
    });

    /// <summary>Runs in the elevated copy of the program. Returns its exit code.</summary>
    public static int RunHelper(string[] args) =>
        CleanupRequest.FromArguments(args) is not { } request ? 87 // ERROR_INVALID_PARAMETER
            : !Environment.IsPrivilegedProcess ? 5 // ERROR_ACCESS_DENIED
            : Task.Run(() => ServeAsync(request)).GetAwaiter().GetResult();

    private static CleanupResult Run(bool delete, CleanupCategory category, Action<CleanupResult> progress, CancellationToken token) =>
        delete ? CleanupCatalog.Clean(category, progress, token) : CleanupCatalog.Scan(category, progress, token);

    private static async Task<int> ServeAsync(CleanupRequest request)
    {
        try
        {
            // Anonymous, so that the other side cannot borrow our administrator rights.
            await using var pipe = new NamedPipeClientStream(".", request.PipeName, PipeDirection.InOut, PipeOptions.Asynchronous,
                TokenImpersonationLevel.Anonymous);
            await pipe.ConnectAsync(ConnectTimeout);

            var cancel = new CancellationTokenSource();
            _ = CancelOnSignalAsync(pipe, cancel);

            void Send(Message message)
            {
                try
                {
                    pipe.Write([.. JsonSerializer.SerializeToUtf8Bytes(message), (byte)'\n']);
                }
                catch (IOException)
                {
                    cancel.Cancel();
                }
            }

            foreach (var category in request.Categories)
            {
                Send(new Message(new CleanupResult(category), false));
                Send(new Message(Run(request.Delete, category, r => Send(new Message(r, false)), cancel.Token), true));
            }
            return 0;
        }
        catch (Exception ex) when (ex is IOException or TimeoutException or UnauthorizedAccessException)
        {
            return 1;
        }
    }

    /// <summary>Cancels when the other side sends anything or goes away.</summary>
    private static async Task CancelOnSignalAsync(Stream pipe, CancellationTokenSource cancel)
    {
        try
        {
            _ = await pipe.ReadAsync(new byte[1]);
        }
        catch (Exception ex) when (ex is IOException or ObjectDisposedException or OperationCanceledException)
        {
        }
        cancel.Cancel();
    }

    private static async Task<List<CleanupResult>> RunElevatedAsync(CleanupRequest request, Action<CleanupResult> progress, CancellationToken token)
    {
        var results = new List<CleanupResult>();
        var missing = CleanupStatus.Failed;
        try
        {
            await using var pipe = new NamedPipeServerStream(request.PipeName, PipeDirection.InOut, 1, PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous | PipeOptions.FirstPipeInstance);
            var start = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = true, Verb = "runas" };
            foreach (string argument in request.ToArguments())
            {
                start.ArgumentList.Add(argument);
            }
            using var helper = Process.Start(start);
            if (helper is not null)
            {
                var connected = pipe.WaitForConnectionAsync(CancellationToken.None);
                await Task.WhenAny(connected, Task.Run(helper.WaitForExit), Task.Delay(ConnectTimeout));
                if (connected.IsCompletedSuccessfully)
                {
                    await ReadResultsAsync(pipe, request, results, progress, token);
                }
            }
        }
        catch (Win32Exception ex)
        {
            missing = ex.NativeErrorCode == ErrorCancelled ? CleanupStatus.Declined : CleanupStatus.Failed;
        }
        catch (Exception ex) when (ex is IOException or JsonException or InvalidOperationException or UnauthorizedAccessException)
        {
            // Categories without a result are reported as failed.
        }
        results.AddRange(request.Categories.Where(c => !results.Exists(r => r.Category == c)).Select(c => new CleanupResult(c, missing)));
        return results;
    }

    private static async Task ReadResultsAsync(NamedPipeServerStream pipe, CleanupRequest request, List<CleanupResult> results,
        Action<CleanupResult> progress, CancellationToken token)
    {
        await using var registration = token.Register(() =>
        {
            try
            {
                pipe.WriteByte(1);
            }
            catch (Exception ex) when (ex is IOException or InvalidOperationException)
            {
                // The helper has already finished.
            }
        });
        using var reader = new StreamReader(pipe, leaveOpen: true);
        while (await reader.ReadLineAsync(CancellationToken.None) is { } line)
        {
            if (JsonSerializer.Deserialize<Message>(line) is not { Result: { } result } message || !request.Categories.Contains(result.Category))
            {
                continue;
            }
            if (message.Final)
            {
                results.Add(result);
            }
            else
            {
                progress(result);
            }
        }
    }
}
