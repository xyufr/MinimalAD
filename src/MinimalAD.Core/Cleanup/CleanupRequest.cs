namespace MinimalAD.Core.Cleanup;

/// <summary>
/// What the elevated helper is asked to do. It takes category names only and never a path, so it cannot be used to
/// delete anything else.
/// </summary>
/// <param name="Channel">Names the pipe for the results.</param>
public sealed record CleanupRequest(bool Delete, Guid Channel, IReadOnlyList<CleanupCategory> Categories)
{
    public const string Argument = "--system-cleanup";

    public string PipeName => $"MinimalAD.Cleanup.{Channel:N}";

    public string[] ToArguments() => [Argument, Delete ? "clean" : "scan", Channel.ToString("N"), string.Join(',', Categories)];

    public static CleanupRequest? FromArguments(string[] args)
    {
        if (args.Length != 4 || args[0] != Argument || args[1] is not ("scan" or "clean") || !Guid.TryParseExact(args[2], "N", out var channel))
        {
            return null;
        }
        var categories = new List<CleanupCategory>();
        foreach (string name in args[3].Split(','))
        {
            // Compared with the names, because Enum.Parse would also take numbers.
            int index = CleanupCatalog.All.ToList().FindIndex(c => c.ToString() == name);
            if (index < 0 || !CleanupCatalog.NeedsAdmin(CleanupCatalog.All[index]) || categories.Contains(CleanupCatalog.All[index]))
            {
                return null;
            }
            categories.Add(CleanupCatalog.All[index]);
        }
        return new CleanupRequest(args[1] == "clean", channel, categories);
    }
}
