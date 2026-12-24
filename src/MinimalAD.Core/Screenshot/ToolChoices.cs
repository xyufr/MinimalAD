using System.Globalization;
using System.Text.Json;

namespace MinimalAD.Core.Screenshot;

/// <summary>
/// The annotation options the user chose, kept for the next screenshot. Anything not chosen is null or absent, and
/// keeps its default.
/// </summary>
public sealed class ToolChoices
{
    /// <summary>0 to 2 (small, medium, large), by tool name.</summary>
    public Dictionary<string, int> Sizes { get; set; } = new();

    /// <summary>"#RRGGBB", by tool name.</summary>
    public Dictionary<string, string> Colors { get; set; } = new();

    public int? ShapeKind { get; set; }
    public int? LineKind { get; set; }
    public int? MosaicKind { get; set; }
    public int? MosaicStrength { get; set; }

    public string ToText() => JsonSerializer.Serialize(this);

    /// <summary>Reads saved text. What is damaged or out of range is left out.</summary>
    public static ToolChoices Parse(string? text)
    {
        ToolChoices? saved = null;
        try
        {
            saved = string.IsNullOrWhiteSpace(text) ? null : JsonSerializer.Deserialize<ToolChoices>(text);
        }
        catch (JsonException)
        {
        }
        if (saved is null)
        {
            return new ToolChoices();
        }
        return new ToolChoices
        {
            Sizes = (saved.Sizes ?? new()).Where(p => p.Value is >= 0 and <= 2).ToDictionary(p => p.Key, p => p.Value),
            Colors = (saved.Colors ?? new()).Where(p => IsColor(p.Value)).ToDictionary(p => p.Key, p => p.Value),
            ShapeKind = InRange(saved.ShapeKind, 2),
            LineKind = InRange(saved.LineKind, 3),
            MosaicKind = InRange(saved.MosaicKind, 7),
            MosaicStrength = InRange(saved.MosaicStrength, 3)
        };
    }

    private static int? InRange(int? index, int count) => index >= 0 && index < count ? index : null;

    private static bool IsColor(string? text) =>
        text is { Length: 7 } && text[0] == '#' &&
        int.TryParse(text.AsSpan(1), NumberStyles.AllowHexSpecifier, CultureInfo.InvariantCulture, out _);
}
