namespace MinimalAD.Service;

public sealed class AntivirusWorker : BackgroundService
{
    private readonly AntivirusRuntime _runtime;
    private readonly PipeIpcServer _ipcServer;
    private readonly ILogger<AntivirusWorker> _logger;

    public AntivirusWorker(
        AntivirusRuntime runtime,
        PipeIpcServer ipcServer,
        ILogger<AntivirusWorker> logger)
    {
        _runtime = runtime;
        _ipcServer = ipcServer;
        _logger = logger;
    }

    protected override async Task ExecuteAsync(CancellationToken stoppingToken)
    {
        _logger.LogInformation("MinimalAD Service starting. Active engine: {Engine}", _runtime.Engine.ActiveEngineDescription);
        _runtime.StartProtection();

        var ipcTask = _ipcServer.RunAsync(stoppingToken);
        var updateTask = RunAutoUpdateLoopAsync(stoppingToken);

        try
        {
            await Task.WhenAll(ipcTask, updateTask).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            // Normal shutdown
        }
        finally
        {
            _runtime.StopProtection();
            _logger.LogInformation("MinimalAD Service stopped cleanly.");
        }
    }

    private async Task RunAutoUpdateLoopAsync(CancellationToken stoppingToken)
    {
        while (!stoppingToken.IsCancellationRequested)
        {
            var cfg = _runtime.ConfigStore.Load();
            int hours = cfg.AutoUpdateIntervalHours <= 0 ? 24 : Math.Clamp(cfg.AutoUpdateIntervalHours, 1, 168);

            // Sleep efficiently with zero polling overhead
            await Task.Delay(TimeSpan.FromHours(hours), stoppingToken).ConfigureAwait(false);

            if (cfg.AutoUpdateIntervalHours > 0)
            {
                try
                {
                    var update = await _runtime.SignatureUpdater.UpdateAsync(stoppingToken).ConfigureAwait(false);
                    _logger.LogInformation("Scheduled signature check: {Success} - {Message}", update.Success, update.Message);
                }
                catch (Exception ex) when (ex is not OperationCanceledException)
                {
                    _logger.LogWarning(ex, "Scheduled signature update failed.");
                }
            }

            _runtime.ScanCache.Save();
        }
    }
}
