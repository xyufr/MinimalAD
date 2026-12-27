using System.Text.Json.Serialization;

namespace MinimalAD.Core.Configuration;

[JsonConverter(typeof(JsonStringEnumConverter))]
public enum PerfMetricKind
{
    Cpu = 0,
    Ram = 1,
    Gpu = 2,
    Ssd = 3,
    Net = 4,
    Def = 5,
    Av = 6
}

[JsonConverter(typeof(JsonStringEnumConverter))]
public enum TaskbarDisplayMode
{
    Compact = 0,
    Standard = 1,
    Graph = 2
}

[JsonConverter(typeof(JsonStringEnumConverter))]
public enum TaskbarPlacementMode
{
    /// <summary>
    /// On the taskbar next to the clock. The name is the one in config.json: older versions put the strip into the
    /// taskbar window. Now it is a window of its own above it.
    /// </summary>
    TaskbarEmbedded = 0,
    FloatingDocked = 1,
    TrayOnly = 2
}

[JsonConverter(typeof(JsonStringEnumConverter))]
public enum PerfThemeMode
{
    Auto = 0,
    Light = 1,
    Dark = 2
}

public sealed class PerformanceMonitorConfig
{
    public bool Enabled { get; set; } = true;
    public TaskbarPlacementMode PlacementMode { get; set; } = TaskbarPlacementMode.TaskbarEmbedded;
    public bool ShowOnSecondaryTaskbars { get; set; } = false;
    public TaskbarDisplayMode DisplayMode { get; set; } = TaskbarDisplayMode.Standard;
    public PerfThemeMode ThemeMode { get; set; } = PerfThemeMode.Auto;

    /// <summary>
    /// Refresh interval in milliseconds. Supported values: 500, 1000, 2000, 5000.
    /// </summary>
    public int RefreshIntervalMs { get; set; } = 1000;

    /// <summary>
    /// Display order of all metrics.
    /// </summary>
    public List<PerfMetricKind> MetricOrder { get; set; } = new()
    {
        PerfMetricKind.Cpu,
        PerfMetricKind.Ram,
        PerfMetricKind.Def,
        PerfMetricKind.Gpu,
        PerfMetricKind.Ssd,
        PerfMetricKind.Net,
        PerfMetricKind.Av
    };

    /// <summary>
    /// Metrics currently shown on the taskbar. Default: CPU, RAM, DEF to stay compact.
    /// </summary>
    public List<PerfMetricKind> EnabledMetrics { get; set; } = new()
    {
        PerfMetricKind.Cpu,
        PerfMetricKind.Ram,
        PerfMetricKind.Def
    };

    // Typography & spacing
    public string FontFamily { get; set; } = "Segoe UI";
    public double FontSize { get; set; } = 11.0;
    public int ItemSpacing { get; set; } = 10;

    // Customizable threshold colors (HTML hex)
    public string ColorLow { get; set; } = "#10B981";      // Green (0-49%, DEF <5%)
    public string ColorMedium { get; set; } = "#EAB308";   // Yellow (50-69%, DEF 5-15%)
    public string ColorHigh { get; set; } = "#F97316";     // Orange (70-89%, DEF 15-30%)
    public string ColorCritical { get; set; } = "#EF4444"; // Red (90-100%, DEF >=30%)

    // Defender high-CPU alert settings
    public bool DefenderAlertEnabled { get; set; } = true;
    public double DefenderAlertCpuThreshold { get; set; } = 30.0;
    public int DefenderAlertDurationSeconds { get; set; } = 10;
    public int DefenderAlertCooldownSeconds { get; set; } = 120;

    // History retention (1, 6, 12, or 24 hours)
    public int HistoryRetentionHours { get; set; } = 24;

    // Startup integration (HKCU Run, no admin required)
    public bool AutoStartWithWindows { get; set; } = false;

    // Optional saved position when in FloatingDocked mode (user-dragged)
    public int? FloatingX { get; set; }
    public int? FloatingY { get; set; }

    public static PerformanceMonitorConfig CreateDefault() => new();

    public void Normalize()
    {
        RefreshIntervalMs = RefreshIntervalMs switch
        {
            <= 500 => 500,
            <= 1500 => 1000,
            <= 3500 => 2000,
            _ => 5000
        };

        HistoryRetentionHours = HistoryRetentionHours switch
        {
            <= 1 => 1,
            <= 6 => 6,
            <= 12 => 12,
            _ => 24
        };

        FontSize = Math.Clamp(FontSize, 8.0, 16.0);
        ItemSpacing = Math.Clamp(ItemSpacing, 2, 28);
        DefenderAlertCpuThreshold = Math.Clamp(DefenderAlertCpuThreshold, 1.0, 100.0);
        DefenderAlertDurationSeconds = Math.Clamp(DefenderAlertDurationSeconds, 1, 600);
        DefenderAlertCooldownSeconds = Math.Clamp(DefenderAlertCooldownSeconds, 10, 3600);

        if (string.IsNullOrWhiteSpace(FontFamily))
        {
            FontFamily = "Segoe UI";
        }

        ColorLow = NormalizeHex(ColorLow, "#10B981");
        ColorMedium = NormalizeHex(ColorMedium, "#EAB308");
        ColorHigh = NormalizeHex(ColorHigh, "#F97316");
        ColorCritical = NormalizeHex(ColorCritical, "#EF4444");

        // Ensure MetricOrder contains every PerfMetricKind exactly once
        MetricOrder ??= new List<PerfMetricKind>();
        var distinctOrder = MetricOrder.Distinct().ToList();
        foreach (var kind in Enum.GetValues<PerfMetricKind>())
        {
            if (!distinctOrder.Contains(kind))
            {
                distinctOrder.Add(kind);
            }
        }
        MetricOrder = distinctOrder;

        EnabledMetrics ??= new List<PerfMetricKind> { PerfMetricKind.Cpu, PerfMetricKind.Ram, PerfMetricKind.Def };
        EnabledMetrics = EnabledMetrics.Distinct().ToList();
    }

    public IReadOnlyList<PerfMetricKind> GetOrderedEnabledMetrics()
    {
        Normalize();
        var enabledSet = EnabledMetrics.ToHashSet();
        return MetricOrder.Where(enabledSet.Contains).ToList();
    }

    public PerformanceMonitorConfig Clone() => new()
    {
        Enabled = Enabled,
        PlacementMode = PlacementMode,
        ShowOnSecondaryTaskbars = ShowOnSecondaryTaskbars,
        DisplayMode = DisplayMode,
        ThemeMode = ThemeMode,
        RefreshIntervalMs = RefreshIntervalMs,
        MetricOrder = new List<PerfMetricKind>(MetricOrder),
        EnabledMetrics = new List<PerfMetricKind>(EnabledMetrics),
        FontFamily = FontFamily,
        FontSize = FontSize,
        ItemSpacing = ItemSpacing,
        ColorLow = ColorLow,
        ColorMedium = ColorMedium,
        ColorHigh = ColorHigh,
        ColorCritical = ColorCritical,
        DefenderAlertEnabled = DefenderAlertEnabled,
        DefenderAlertCpuThreshold = DefenderAlertCpuThreshold,
        DefenderAlertDurationSeconds = DefenderAlertDurationSeconds,
        DefenderAlertCooldownSeconds = DefenderAlertCooldownSeconds,
        HistoryRetentionHours = HistoryRetentionHours,
        AutoStartWithWindows = AutoStartWithWindows,
        FloatingX = FloatingX,
        FloatingY = FloatingY
    };

    private static string NormalizeHex(string? hex, string fallback)
    {
        if (string.IsNullOrWhiteSpace(hex))
        {
            return fallback;
        }
        hex = hex.Trim();
        if (!hex.StartsWith('#'))
        {
            hex = "#" + hex;
        }
        if (hex.Length == 7 && uint.TryParse(hex.AsSpan(1), System.Globalization.NumberStyles.HexNumber, null, out _))
        {
            return hex.ToUpperInvariant();
        }
        return fallback;
    }
}
