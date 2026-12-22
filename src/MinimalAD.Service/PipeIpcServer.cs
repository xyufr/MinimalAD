using System.Diagnostics;
using System.IO.Pipes;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Text.Json;
using MinimalAD.Core.Configuration;
using MinimalAD.Core.Engine;
using MinimalAD.Core.Ipc;
using MinimalAD.Core.Optimization;
using MinimalAD.Core.SecurityCenter;

namespace MinimalAD.Service;

/// <summary>
/// Named Pipe server bridging MinimalAD Windows Service and the WPF UI / System Tray client.
/// </summary>
public sealed class PipeIpcServer
{
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNameCaseInsensitive = true
    };

    private readonly AntivirusRuntime _runtime;
    private readonly ILogger<PipeIpcServer> _logger;

    public PipeIpcServer(AntivirusRuntime runtime, ILogger<PipeIpcServer> logger)
    {
        _runtime = runtime;
        _logger = logger;
    }

    public async Task RunAsync(CancellationToken cancellationToken)
    {
        while (!cancellationToken.IsCancellationRequested)
        {
            NamedPipeServerStream? server = null;
            try
            {
                server = CreateServerPipe();
                await server.WaitForConnectionAsync(cancellationToken).ConfigureAwait(false);
                var activePipe = server;
                server = null;

                _ = Task.Run(() => HandleClientAsync(activePipe, cancellationToken), cancellationToken);
            }
            catch (OperationCanceledException)
            {
                server?.Dispose();
                break;
            }
            catch (Exception ex)
            {
                server?.Dispose();
                _logger.LogWarning(ex, "Named pipe accept error; retrying shortly.");
                await Task.Delay(500, cancellationToken).ConfigureAwait(false);
            }
        }
    }

    private static NamedPipeServerStream CreateServerPipe()
    {
        try
        {
            var security = new PipeSecurity();
            security.AddAccessRule(new PipeAccessRule(
                new SecurityIdentifier(WellKnownSidType.LocalSystemSid, null),
                PipeAccessRights.FullControl,
                AccessControlType.Allow));
            security.AddAccessRule(new PipeAccessRule(
                new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid, null),
                PipeAccessRights.FullControl,
                AccessControlType.Allow));
            security.AddAccessRule(new PipeAccessRule(
                new SecurityIdentifier(WellKnownSidType.AuthenticatedUserSid, null),
                PipeAccessRights.ReadWrite,
                AccessControlType.Allow));

            return NamedPipeServerStreamAcl.Create(
                PipeConstants.PipeName,
                PipeDirection.InOut,
                NamedPipeServerStream.MaxAllowedServerInstances,
                PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous,
                inBufferSize: 16 * 1024,
                outBufferSize: 64 * 1024,
                security);
        }
        catch
        {
            // Fallback for constrained sandboxes where setting custom DACLs is restricted
            return new NamedPipeServerStream(
                PipeConstants.PipeName,
                PipeDirection.InOut,
                NamedPipeServerStream.MaxAllowedServerInstances,
                PipeTransmissionMode.Byte,
                PipeOptions.Asynchronous);
        }
    }

    private async Task HandleClientAsync(NamedPipeServerStream pipe, CancellationToken ct)
    {
        await using (pipe)
        {
            try
            {
                using var reader = new StreamReader(pipe, Encoding.UTF8, leaveOpen: true);
                await using var writer = new StreamWriter(pipe, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true };

                var line = await reader.ReadLineAsync(ct).ConfigureAwait(false);
                if (string.IsNullOrWhiteSpace(line))
                {
                    return;
                }

                var request = JsonSerializer.Deserialize<IpcRequest>(line, JsonOptions);
                var response = request is null
                    ? new IpcResponse(false, "Invalid IPC request")
                    : await DispatchAsync(request, ct).ConfigureAwait(false);

                var responseJson = JsonSerializer.Serialize(response, JsonOptions);
                await writer.WriteLineAsync(responseJson.AsMemory(), ct).ConfigureAwait(false);
            }
            catch (Exception ex) when (ex is not OperationCanceledException)
            {
                _logger.LogDebug(ex, "IPC client session ended with error.");
            }
        }
    }

    private async Task<IpcResponse> DispatchAsync(IpcRequest request, CancellationToken ct)
    {
        try
        {
            switch (request.Action)
            {
                case "GetTelemetry":
                    return Ok(_runtime.CaptureTelemetry());

                case "GetConfig":
                    return Ok(_runtime.ConfigStore.Load());

                case "SaveConfig":
                {
                    if (string.IsNullOrWhiteSpace(request.PayloadJson))
                    {
                        return new IpcResponse(false, "Missing config payload");
                    }
                    var cfg = JsonSerializer.Deserialize<MinimalAdConfig>(request.PayloadJson, JsonOptions);
                    if (cfg is null)
                    {
                        return new IpcResponse(false, "Invalid config JSON");
                    }
                    _runtime.ConfigStore.Save(cfg);
                    _runtime.Engine.ReloadSignatures();
                    if (cfg.RealTimeProtectionEnabled)
                    {
                        _runtime.StartProtection();
                    }
                    else
                    {
                        _runtime.StopProtection();
                    }
                    return Ok(cfg);
                }

                case "ToggleRealTime":
                {
                    var cfg = _runtime.ConfigStore.Load();
                    cfg.RealTimeProtectionEnabled = !cfg.RealTimeProtectionEnabled;
                    _runtime.ConfigStore.Save(cfg);
                    if (cfg.RealTimeProtectionEnabled)
                    {
                        _runtime.StartProtection();
                    }
                    else
                    {
                        _runtime.StopProtection();
                    }
                    return Ok(_runtime.CaptureTelemetry());
                }

                case "ScanFile":
                {
                    if (string.IsNullOrWhiteSpace(request.TargetPath))
                    {
                        return new IpcResponse(false, "Missing TargetPath");
                    }
                    var res = await _runtime.Engine.ScanFileAsync(request.TargetPath, isRealTimeScan: false, bypassCache: false, ct).ConfigureAwait(false);
                    _runtime.RecordEvent(res);
                    if (res.Verdict == ScanVerdict.MalwareDetected && _runtime.ConfigStore.Load().AutoQuarantineThreats && !string.IsNullOrEmpty(res.ThreatName))
                    {
                        try
                        {
                            _runtime.QuarantineManager.QuarantineFile(res.FilePath, res.ThreatName);
                            _runtime.ScanCache.Invalidate(res.FilePath);
                        }
                        catch { }
                    }
                    _runtime.ScanCache.Save();
                    return Ok(res);
                }

                case "ScanDirectory":
                {
                    if (string.IsNullOrWhiteSpace(request.TargetPath))
                    {
                        return new IpcResponse(false, "Missing TargetPath");
                    }
                    var sw = Stopwatch.StartNew();
                    var list = await _runtime.Engine.ScanDirectoryAsync(request.TargetPath, null, ct).ConfigureAwait(false);
                    var cfg = _runtime.ConfigStore.Load();
                    var threats = list.Where(r => r.Verdict == ScanVerdict.MalwareDetected).ToList();
                    foreach (var threat in threats)
                    {
                        _runtime.RecordEvent(threat);
                        if (cfg.AutoQuarantineThreats && !string.IsNullOrEmpty(threat.ThreatName))
                        {
                            try
                            {
                                _runtime.QuarantineManager.QuarantineFile(threat.FilePath, threat.ThreatName);
                                _runtime.ScanCache.Invalidate(threat.FilePath);
                            }
                            catch { }
                        }
                    }

                    var summary = new DirectoryScanSummary(
                        request.TargetPath,
                        list.Count,
                        list.Count(r => r.Verdict == ScanVerdict.Clean),
                        threats.Count,
                        list.Count(r => r.Verdict == ScanVerdict.Skipped),
                        list.Count(r => r.FromCache),
                        Math.Round(sw.Elapsed.TotalMilliseconds, 2),
                        threats,
                        list.Take(100).ToList());
                    return Ok(summary);
                }

                case "UpdateSignatures":
                {
                    var result = await _runtime.SignatureUpdater.UpdateAsync(ct).ConfigureAwait(false);
                    return Ok(result);
                }

                case "ImportSignatureFile":
                {
                    if (string.IsNullOrWhiteSpace(request.TargetPath))
                    {
                        return new IpcResponse(false, "Missing TargetPath");
                    }
                    var result = _runtime.SignatureUpdater.ImportLocalSignatureFile(request.TargetPath);
                    return Ok(result);
                }

                case "ClearScanCache":
                {
                    _runtime.ScanCache.Clear();
                    _runtime.ScanCache.Save();
                    return Ok(true);
                }

                case "ListQuarantine":
                    return Ok(_runtime.QuarantineManager.ListItems());

                case "RestoreQuarantine":
                {
                    if (string.IsNullOrWhiteSpace(request.TargetPath))
                    {
                        return new IpcResponse(false, "Missing quarantine ID");
                    }
                    return Ok(_runtime.QuarantineManager.Restore(request.TargetPath));
                }

                case "DeleteQuarantine":
                {
                    if (string.IsNullOrWhiteSpace(request.TargetPath))
                    {
                        return new IpcResponse(false, "Missing quarantine ID");
                    }
                    return Ok(_runtime.QuarantineManager.Delete(request.TargetPath));
                }

                case "InspectWsc":
                    return Ok(WscComplianceInspector.Inspect());

                case "GetDefenderOptimizationState":
                    return Ok(DefenderOptimizer.QueryCurrentState());

                default:
                    return new IpcResponse(false, $"Unknown IPC action '{request.Action}'");
            }
        }
        catch (Exception ex)
        {
            return new IpcResponse(false, ex.Message);
        }
    }

    private static IpcResponse Ok<T>(T payload) =>
        new(true, null, JsonSerializer.Serialize(payload, JsonOptions));
}
