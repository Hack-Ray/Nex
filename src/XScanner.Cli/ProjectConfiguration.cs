using System.Text.Json;

namespace XScanner.Cli;

public sealed record SqlProfile(string Name, string Server, string Authentication, string? Username, IReadOnlyList<string> Databases);
public sealed record ProjectConfiguration(SqlProfile? SqlProfile = null);

public static class ProjectRoot
{
    public const string StateDirectory = ".xscanner";

    public static string? Find(string start)
    {
        for (var directory = new DirectoryInfo(Path.GetFullPath(start)); directory is not null; directory = directory.Parent)
            if (Directory.Exists(Path.Combine(directory.FullName, StateDirectory))) return directory.FullName;
        return null;
    }

    public static string Initialize(string root)
    {
        var state = Path.Combine(Path.GetFullPath(root), StateDirectory);
        Directory.CreateDirectory(state);
        var config = Path.Combine(state, "config.json");
        if (!File.Exists(config)) Save(root, new());
        return state;
    }

    public static string SelectInitializationRoot(string currentDirectory, TextReader input, TextWriter output)
    {
        var current = Path.GetFullPath(currentDirectory);
        var existing = Find(current);
        if (existing is not null) return existing;

        var probable = FindProbableParent(current);
        if (probable is null || probable.Equals(current, StringComparison.OrdinalIgnoreCase)) return current;

        output.WriteLine("A probable repository root was found:");
        output.WriteLine();
        output.WriteLine(probable);
        output.WriteLine();
        output.WriteLine("Current directory:");
        output.WriteLine(current);
        output.WriteLine();
        output.WriteLine("Initialize which directory?");
        output.WriteLine();
        output.WriteLine($"1. {Path.GetFileName(probable)}");
        output.WriteLine($"2. {Path.GetFileName(current)}");
        output.WriteLine();
        output.Write("Default: 1 > ");
        var choice = input.ReadLine()?.Trim();
        return choice == "2" ? current : probable;
    }

    private static string? FindProbableParent(string current)
    {
        for (var directory = new DirectoryInfo(current).Parent; directory is not null; directory = directory.Parent)
            if (HasRootSignal(directory.FullName)) return directory.FullName;
        return null;
    }

    private static bool HasRootSignal(string directory) =>
        Directory.Exists(Path.Combine(directory, ".git")) ||
        Directory.Exists(Path.Combine(directory, StateDirectory)) ||
        Directory.EnumerateFiles(directory, "*.sln", SearchOption.TopDirectoryOnly).Any() ||
        Directory.EnumerateFiles(directory, "Directory.Build.*", SearchOption.TopDirectoryOnly).Any();

    public static ProjectConfiguration Load(string root)
    {
        var path = Path.Combine(root, StateDirectory, "config.json");
        return JsonSerializer.Deserialize<ProjectConfiguration>(File.ReadAllText(path)) ?? new();
    }

    public static void Save(string root, ProjectConfiguration configuration)
    {
        var state = Path.Combine(root, StateDirectory);
        Directory.CreateDirectory(state);
        File.WriteAllText(Path.Combine(state, "config.json"), JsonSerializer.Serialize(configuration, new JsonSerializerOptions { WriteIndented = true }));
    }
}
