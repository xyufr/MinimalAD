using System.Globalization;
using System.Xml.Linq;

namespace MinimalAD.Core.Startup;

/// <param name="Program">Null when the action is a COM class instead of a program.</param>
public sealed record StartupTaskAction(string? Program, string Arguments, string? ClassId);

/// <param name="Enabled">Whether at least one logon or boot trigger is on; the task itself has its own switch.</param>
public sealed record StartupTask(bool AtBoot, bool Enabled, IReadOnlyList<StartupTaskAction> Actions);

/// <summary>Reads the parts of a Task Scheduler definition that matter at startup.</summary>
public static class StartupTaskXml
{
    /// <summary>Returns null when the task does not start at logon or boot.</summary>
    public static StartupTask? Parse(string xml, DateTimeOffset now)
    {
        var root = XDocument.Parse(xml).Root!;
        var ns = root.GetDefaultNamespace();

        var triggers = root.Element(ns + "Triggers")?.Elements()
            .Where(t => t.Name.LocalName is "LogonTrigger" or "BootTrigger")
            .ToList();
        if (triggers is null || triggers.Count == 0)
        {
            return null;
        }

        var active = triggers.Where(t => IsActive(t, ns, now)).ToList();
        // A task with both kinds is listed under boot, because that comes first.
        bool atBoot = (active.Count > 0 ? active : triggers).Any(t => t.Name.LocalName == "BootTrigger");

        var actions = new List<StartupTaskAction>();
        foreach (var action in root.Element(ns + "Actions")?.Elements() ?? [])
        {
            if (action.Name.LocalName == "Exec")
            {
                actions.Add(new StartupTaskAction(
                    action.Element(ns + "Command")?.Value.Trim() ?? "",
                    action.Element(ns + "Arguments")?.Value.Trim() ?? "",
                    null));
            }
            else if (action.Name.LocalName == "ComHandler")
            {
                actions.Add(new StartupTaskAction(null, "", action.Element(ns + "ClassId")?.Value.Trim()));
            }
        }
        return new StartupTask(atBoot, active.Count > 0, actions);
    }

    private static bool IsActive(XElement trigger, XNamespace ns, DateTimeOffset now)
    {
        if (trigger.Element(ns + "Enabled")?.Value.Trim() is "false" or "0")
        {
            return false;
        }
        return !DateTimeOffset.TryParse(trigger.Element(ns + "EndBoundary")?.Value, CultureInfo.InvariantCulture,
                   DateTimeStyles.AssumeLocal, out var end) || end > now;
    }
}
