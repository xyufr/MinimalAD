using MinimalAD.Core.Ipc;
using MinimalAD.Service;

var builder = Host.CreateApplicationBuilder(args);

builder.Services.AddWindowsService(options =>
{
    options.ServiceName = PipeConstants.ServiceName;
});

builder.Services.AddSingleton<AntivirusRuntime>();
builder.Services.AddSingleton<PipeIpcServer>();
builder.Services.AddHostedService<AntivirusWorker>();

builder.Logging.SetMinimumLevel(LogLevel.Information);

var host = builder.Build();
await host.RunAsync();
