using System.Globalization;
using System.Text.RegularExpressions;
using System.Xml;
using System.Xml.Linq;

namespace Nex.CSharp;

internal enum LinkKind
{
    /// <summary>A library or the name of an assembly.</summary>
    Reference,
    Project,
    Package,
}

/// <summary>What a project says it uses.</summary>
/// <param name="Paths">Where it may be. Several when that depends on the configuration.</param>
/// <param name="Unknown">The property without which the path cannot be told.</param>
/// <param name="InBuild">False when the project does not compile against it.</param>
internal sealed record Link(
    LinkKind Kind, string Name, IReadOnlyList<string> Paths, string? Unknown, bool Conditional, bool InBuild,
    SourceFile DeclaredIn, int Line)
{
    public bool IsPackage => Kind == LinkKind.Package || Paths.Any(IsPackagePath);

    /// <summary>Where NuGet puts the libraries of old projects.</summary>
    public static bool IsPackagePath(string path) => path.Contains("/packages/", StringComparison.OrdinalIgnoreCase)
        || path.Contains("/.nuget/", StringComparison.OrdinalIgnoreCase);
}

/// <summary>What a .csproj file and the files that it imports say. Nothing is built.</summary>
internal sealed class Project(SourceFile file)
{
    public SourceFile File { get; } = file;

    /// <summary>Null when it depends on something unknown.</summary>
    public string? AssemblyName { get; set; }
    public string? PackageId { get; set; }
    public string Constants { get; set; } = "";
    public string Framework { get; set; } = "";
    public string LanguageVersion { get; set; } = "";
    public List<string> GlobalUsings { get; } = [];
    public HashSet<SourceFile> Code { get; } = [];

    /// <summary>Whether a file that is not in <see cref="Code"/> is certainly not compiled.</summary>
    public bool KnowsItsCode { get; set; } = true;
    public List<Link> Links { get; } = [];

    /// <summary>
    /// Uses parts of .NET that are no package and that nex does not have, such as ASP.NET.
    /// </summary>
    public bool HasOtherFrameworks { get; set; }
}

/// <summary>
/// Reads the part of MSBuild that tells which code and libraries belong to a project. It
/// runs no targets and no tools, and opens no file that nex did not find.
/// </summary>
internal sealed partial class ProjectReader
{
    private static readonly string[] Configurations = ["Release", "Debug"];

    private static readonly string[] ImplicitUsings =
    [
        "System", "System.Collections.Generic", "System.IO", "System.Linq", "System.Net.Http",
        "System.Threading", "System.Threading.Tasks",
    ];

    private readonly Dictionary<SourceFile, XElement?> _documents = [];
    private readonly FileTable _files;
    private readonly Action<SourceFile, string, string, int> _report;
    private readonly Dictionary<string, HashSet<string>> _solutions;

    public ProjectReader(FileTable files, Action<SourceFile, string, string, int> report)
    {
        _files = files;
        _report = report;
        _solutions = Solutions(files);
    }

    public Project Read(SourceFile file) => new Evaluation(this, file).Run();

    /// <summary>The folders of the solutions that list a project, by its path.</summary>
    private static Dictionary<string, HashSet<string>> Solutions(FileTable files)
    {
        var solutions = new Dictionary<string, HashSet<string>>(StringComparer.OrdinalIgnoreCase);
        foreach (var solution in files.All.Where(f => f.Is(".sln") || f.Is(".slnx")))
        {
            foreach (Match match in ListedProject().Matches(solution.Text))
            {
                var path = Paths.Join(solution.Folder, match.Groups[1].Value);
                if (!solutions.TryGetValue(path, out var folders))
                    solutions[path] = folders = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                folders.Add(solution.Folder);
            }
        }
        return solutions;
    }

    private XElement? Document(SourceFile file)
    {
        if (_documents.TryGetValue(file, out var known))
            return known;
        XElement? root = null;
        try
        {
            var settings = new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null };
            using var reader = XmlReader.Create(new StringReader(file.Text), settings);
            root = XDocument.Load(reader, LoadOptions.SetLineInfo).Root;
            if (root?.Name.LocalName != "Project")
            {
                root = null;
                _report(file, "parse_error", "this is not a project file", 1);
            }
        }
        catch (XmlException error)
        {
            // The message could quote the file.
            _report(file, "parse_error", "the project file is not valid XML", Math.Max(error.LineNumber, 1));
        }
        return _documents[file] = root;
    }

    [GeneratedRegex("""["']([^"'\r\n]+\.csproj)["']""", RegexOptions.IgnoreCase)]
    private static partial Regex ListedProject();

    [GeneratedRegex(@"\$\(([^()]*(?:\((?:[^()]|\([^()]*\))*\)[^()]*)*)\)")]
    private static partial Regex Property();

    [GeneratedRegex(@"GetPathOfFileAbove\(\s*'?([^',()]+?)'?\s*(?:,|\))", RegexOptions.IgnoreCase)]
    private static partial Regex FileAbove();

    [GeneratedRegex(@"%([0-9a-fA-F]{2})")]
    private static partial Regex Escape();

    [GeneratedRegex(@"^\w+$")]
    private static partial Regex Word();

    /// <summary>One project. Like MSBuild it reads all properties first and then all items.</summary>
    private sealed class Evaluation
    {
        private readonly ProjectReader _reader;
        private readonly SourceFile _file;
        private readonly Project _project;
        private readonly HashSet<SourceFile> _imported = [];
        private readonly List<(SourceFile File, XElement Group, bool? Applies)> _items = [];

        /// <summary>Null when the value depends on something unknown.</summary>
        private readonly Dictionary<string, string?> _properties = new(StringComparer.OrdinalIgnoreCase);

        /// <summary>Set while reading items, which can depend on how somebody builds.</summary>
        private bool _anyConfiguration;

        public Evaluation(ProjectReader reader, SourceFile file)
        {
            _reader = reader;
            _file = file;
            _project = new Project(file);
            _properties["MSBuildProjectName"] = Paths.WithoutExtension(file.Name);
            _properties["MSBuildProjectFile"] = Paths.Last(file.Name);
            _properties["MSBuildProjectExtension"] = ".csproj";
            _properties["MSBuildProjectDirectory"] = file.Folder;
            _properties["MSBuildProjectFullPath"] = file.FullPath;
            // What gets installed, not what a developer debugs.
            _properties["Configuration"] = Configurations[0];
            _properties["Platform"] = "AnyCPU";
            _properties["DefineConstants"] = "TRACE";
            if (reader._solutions.GetValueOrDefault(file.FullPath) is { Count: 1 } folders)
                _properties["SolutionDir"] = folders.Single() + "/";
        }

        public Project Run()
        {
            if (_reader.Document(_file) is not { } root)
            {
                _project.KnowsItsCode = false;
                return _project;
            }
            bool Imports(string name) => root.Elements().Any(e => e.Name.LocalName == "Import"
                && (e.Attribute("Project")?.Value.EndsWith(name, StringComparison.OrdinalIgnoreCase) ?? false));
            var isSdk = root.Attribute("Sdk") is not null
                || root.Elements().Any(e => e.Name.LocalName is "Sdk" || e.Attribute("Sdk") is not null);
            if (isSdk || Imports("Microsoft.Common.props"))
                Import(_reader.Above(_file.Folder, "Directory.Build.props"));
            Properties(_file, root);
            if (isSdk || Imports("Microsoft.CSharp.targets"))
                Import(_reader.Above(_file.Folder, "Directory.Build.targets"));

            _project.AssemblyName = Setting("AssemblyName", _properties["MSBuildProjectName"]);
            _project.PackageId = Setting("PackageId", _project.AssemblyName);
            _project.LanguageVersion = Setting("LangVersion", "") ?? "";
            _project.Constants = Setting("DefineConstants", "") ?? "";
            _project.Framework = (Setting("TargetFramework", null) ?? Setting("TargetFrameworks", "") ?? "")
                .Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).FirstOrDefault("");
            if (_project.AssemblyName is null)
                Report(_file, root, "unresolved_property", "the name of the assembly uses an unknown property");
            var sdk = root.Attribute("Sdk")?.Value.Split('/')[0];
            _project.HasOtherFrameworks = (isSdk && !"Microsoft.NET.Sdk".Equals(sdk, StringComparison.OrdinalIgnoreCase))
                || IsOn("UseWPF", "true") || IsOn("UseWindowsForms", "true");
            if (IsOn("ImplicitUsings", "enable"))
                _project.GlobalUsings.AddRange(ImplicitUsings);
            if (isSdk && !IsOff("EnableDefaultItems") && !IsOff("EnableDefaultCompileItems"))
                AddDefaultCode();

            foreach (var (file, group, applies) in _items)
            {
                foreach (var item in group.Elements())
                    Item(file, item, applies);
            }
            return _project;
        }

        private bool IsOn(string name, string word) => _properties.GetValueOrDefault(name) is { } value
            && (value.Equals(word, StringComparison.OrdinalIgnoreCase) || value.Equals("true", StringComparison.OrdinalIgnoreCase));

        private bool IsOff(string name) =>
            "false".Equals(_properties.GetValueOrDefault(name), StringComparison.OrdinalIgnoreCase);

        /// <summary>An empty property is like none.</summary>
        private string? Setting(string name, string? otherwise) =>
            !_properties.TryGetValue(name, out var value) || value == "" ? otherwise : value;

        private void AddDefaultCode()
        {
            var prefix = _file.Folder + "/";
            foreach (var code in _reader.Below(prefix))
            {
                // MSBuild leaves out folders like .vs.
                if (!code.FullPath.AsSpan(prefix.Length - 1).Contains("/.", StringComparison.Ordinal))
                    _project.Code.Add(code);
            }
        }

        private void Report(SourceFile file, XObject at, string code, string detail) =>
            _reader._report(file, code, detail, Line(at));

        private static int Line(XObject at) => Math.Max(((IXmlLineInfo)at).LineNumber, 1);

        // ---- Properties ------------------------------------------------------------------

        private void Import(SourceFile? file)
        {
            if (file is not null && _imported.Add(file) && _reader.Document(file) is { } root)
                Properties(file, root);
        }

        private void Properties(SourceFile file, XElement root, bool? applies = true)
        {
            foreach (var element in root.Elements())
            {
                var condition = Both(applies, Holds(file, element));
                switch (element.Name.LocalName)
                {
                    case "PropertyGroup" when condition != false:
                        foreach (var property in element.Elements())
                            Define(file, property, Both(condition, Holds(file, property)));
                        break;
                    case "ItemGroup":
                        // Its condition can use properties that come later.
                        _items.Add((file, element, applies));
                        break;
                    case "ImportGroup" when condition != false:
                        Properties(file, element, condition);
                        break;
                    case "Choose":
                        Choose(file, element, applies);
                        break;
                    case "Import" when condition != false && element.Attribute("Sdk") is null:
                        Import(file, element, condition);
                        break;
                }
            }
        }

        private void Choose(SourceFile file, XElement choose, bool? applies)
        {
            bool? earlier = false;
            foreach (var branch in choose.Elements())
            {
                var holds = branch.Name.LocalName == "Otherwise" ? true : Holds(file, branch);
                var condition = Both(Both(applies, !earlier), holds);
                if (condition != false)
                    Properties(file, branch, condition);
                earlier = earlier == true || holds == true ? true : earlier == false && holds == false ? false : null;
            }
        }

        private void Define(SourceFile file, XElement property, bool? applies)
        {
            if (applies == false)
                return;
            var name = property.Name.LocalName;
            var value = Expand(file, property.Value.Trim());
            var old = _properties.GetValueOrDefault(name);
            _properties[name] = value.Missing is null && (applies == true || value.Text == old) ? value.Text : null;
        }

        private void Import(SourceFile file, XElement import, bool? condition)
        {
            var text = import.Attribute("Project")?.Value ?? "";
            if (FileAbove().Match(text) is { Success: true } above)
            {
                // The usual way to continue with the Directory.Build.props of the folder around.
                var folder = text.Contains("..", StringComparison.Ordinal) ? Paths.Parent(file.Folder) : file.Folder;
                Import(_reader.Above(folder, above.Groups[1].Value));
                return;
            }
            var path = Expand(file, text);
            if (path.Missing is { } missing)
            {
                // Files of the SDK, of Visual Studio and of packages.
                if (!IsToolProperty(missing))
                    Report(file, import, "unresolved_property", $"the path of an imported file uses {missing}");
                return;
            }
            var found = _reader._files.Match(Paths.Join(file.Folder, path.Text)).ToList();
            foreach (var one in found)
                Import(one);
            var isPackage = path.Text.Contains("packages", StringComparison.OrdinalIgnoreCase);
            if (found.Count == 0 && condition == true && !isPackage && !path.Text.Contains('*'))
                Report(file, import, "not_found", "an imported project file is not in any source");
        }

        private static bool IsToolProperty(string name) =>
            name.StartsWith("$(MSBuild", StringComparison.OrdinalIgnoreCase)
            || name.StartsWith("$(VS", StringComparison.OrdinalIgnoreCase)
            || name.StartsWith("$(NuGet", StringComparison.OrdinalIgnoreCase)
            || name.StartsWith("$(VisualStudio", StringComparison.OrdinalIgnoreCase);

        private static bool? Both(bool? a, bool? b) =>
            a == false || b == false ? false : a == true && b == true ? true : null;

        private bool? Holds(SourceFile file, XElement element) => Condition.Evaluate(
            element.Attribute("Condition")?.Value,
            text =>
            {
                var value = Expand(file, text);
                return new Condition.Operand(value.Text, value.Undefined, value.Missing is not null && !value.Undefined);
            },
            path =>
            {
                if (_reader._files.Find(Paths.Join(file.Folder, path)).Count > 0)
                    return true;
                // Folders and files of other types exist without being known here.
                return CSharpAnalyzer.IsKnownType(path) ? false : null;
            });

        /// <param name="Text">The value, where unknown parts are empty.</param>
        /// <param name="Missing">The first unknown part, for people.</param>
        /// <param name="Undefined">Whether all unknown parts are properties that no file defines.</param>
        private readonly record struct Expanded(string Text, string? Missing, bool Undefined);

        private Expanded Expand(SourceFile file, string text, IReadOnlyDictionary<string, string>? pinned = null)
        {
            string? missing = null;
            var undefined = true;
            void Miss(string name, bool isUndefined)
            {
                missing ??= name;
                undefined &= isUndefined;
            }
            var result = Property().Replace(text, match =>
            {
                var name = match.Groups[1].Value.Trim();
                if (pinned?.GetValueOrDefault(name) is { } fixedValue)
                    return fixedValue;
                if (_anyConfiguration && pinned is null && IsChoice(name))
                    Miss($"$({name})", false);
                else if (OwnProperty(file, name) is { } own)
                    return own;
                else if (_properties.TryGetValue(name, out var value))
                {
                    if (value is not null)
                        return value;
                    Miss($"$({name})", false);
                }
                else if (Word().IsMatch(name))
                    Miss($"$({name})", true);
                else
                    Miss("a function", false);
                return "";
            });
            if (result.Contains("@(") || result.Contains("%("))
                Miss("a list", false);
            result = Escape().Replace(result, m =>
                ((char)int.Parse(m.Groups[1].Value, NumberStyles.HexNumber, CultureInfo.InvariantCulture)).ToString());
            return new Expanded(result, missing, missing is not null && undefined);
        }

        /// <summary>What a developer chooses for each build.</summary>
        private bool IsChoice(string name) =>
            name.Equals("Configuration", StringComparison.OrdinalIgnoreCase)
            || name.Equals("Platform", StringComparison.OrdinalIgnoreCase)
            || (name.Equals("TargetFramework", StringComparison.OrdinalIgnoreCase) && _properties.ContainsKey("TargetFrameworks"));

        private static string? OwnProperty(SourceFile file, string name) => name.ToLowerInvariant() switch
        {
            "msbuildthisfiledirectory" => file.Folder + "/",
            "msbuildthisfile" => Paths.Last(file.Name),
            "msbuildthisfilename" => Paths.WithoutExtension(file.Name),
            "msbuildthisfilefullpath" => file.FullPath,
            _ => null,
        };

        // ---- Items -----------------------------------------------------------------------

        private void Item(SourceFile file, XElement item, bool? applies)
        {
            var kind = item.Name.LocalName;
            var condition = Applies();
            // Code is compiled for one framework, but every configuration can use a library.
            if (kind is "Reference" or "ProjectReference" or "PackageReference")
            {
                _anyConfiguration = true;
                var always = Applies();
                _anyConfiguration = false;
                if (always is null && condition is not null)
                    condition = true;
            }
            if (condition == false)
                return;
            switch (kind)
            {
                case "Compile":
                    Compile(file, item, condition);
                    break;
                case "Reference":
                    foreach (var name in Names(item, "Remove"))
                        Remove(LinkKind.Reference, name, condition);
                    foreach (var name in Names(item, "Include"))
                        Reference(file, item, name, condition);
                    break;
                case "ProjectReference":
                    foreach (var name in Names(item, "Remove"))
                        Remove(LinkKind.Project, Paths.WithoutExtension(name), condition);
                    foreach (var name in Names(item, "Include"))
                        ProjectReference(file, item, name, condition);
                    break;
                case "FrameworkReference":
                    _project.HasOtherFrameworks = true;
                    break;
                case "PackageReference":
                    foreach (var name in Names(item, "Include"))
                        Add(LinkKind.Package, name, [], null);
                    break;
                case "Using" when item.Attribute("Include")?.Value is { } name:
                    var alias = item.Attribute("Alias")?.Value;
                    var isStatic = "true".Equals(item.Attribute("Static")?.Value, StringComparison.OrdinalIgnoreCase);
                    _project.GlobalUsings.Add((isStatic ? "static " : alias is null ? "" : $"{alias} = ") + name.Trim());
                    break;
            }

            bool? Applies() => Both(applies, Both(Holds(file, item.Parent!), Holds(file, item)));

            void Add(LinkKind link, string name, IReadOnlyList<string> paths, string? unknown, bool inBuild = true, XObject? at = null) =>
                _project.Links.Add(new Link(link, name, paths, unknown, condition is null, inBuild, file, Line(at ?? item)));

            void Reference(SourceFile file, XElement item, string include, bool? condition)
            {
                var hint = item.Elements().FirstOrDefault(e => e.Name.LocalName == "HintPath");
                var path = hint?.Value.Trim() ?? item.Attribute("HintPath")?.Value;
                var isPath = include.IndexOfAny(['/', '\\']) >= 0
                    || include.EndsWith(".dll", StringComparison.OrdinalIgnoreCase);
                if (isPath)
                    path ??= include;
                var name = isPath ? Paths.WithoutExtension(include) : include.Split(',')[0].Trim();
                if (path is null)
                {
                    var unknown = Expand(file, name);
                    Add(LinkKind.Reference, unknown.Text, [], unknown.Missing);
                    return;
                }
                var (paths, missing) = Places(file, path);
                if (isPath && path.Contains('*'))
                {
                    foreach (var library in paths.SelectMany(_reader._files.Match).Where(f => f.Is(".dll")))
                        Add(LinkKind.Reference, Paths.WithoutExtension(library.Name), [library.FullPath], null);
                    if (missing is null)
                        return;
                }
                Add(LinkKind.Reference, Expand(file, name).Text, paths, missing, at: hint);
            }

            void ProjectReference(SourceFile file, XElement item, string include, bool? condition)
            {
                var inBuild = !Children(item, "ReferenceOutputAssembly").Any(v => v.Equals("false", StringComparison.OrdinalIgnoreCase));
                var (paths, missing) = Places(file, include);
                foreach (var path in paths.DefaultIfEmpty(""))
                {
                    if (path.Contains('*'))
                    {
                        foreach (var project in _reader._files.Match(path).Where(f => f.Is(".csproj")))
                            Add(LinkKind.Project, Paths.WithoutExtension(project.Name), [project.FullPath], null, inBuild);
                    }
                    else
                    {
                        Add(LinkKind.Project, Paths.WithoutExtension(include), path == "" ? [] : [path], missing, inBuild);
                    }
                }
            }
        }

        private void Remove(LinkKind kind, string name, bool? condition)
        {
            if (condition == true)
                _project.Links.RemoveAll(l => l.Kind == kind && l.Name.Equals(name.Split(',')[0].Trim(), StringComparison.OrdinalIgnoreCase));
        }

        private static IEnumerable<string> Children(XElement item, string name) =>
            item.Elements().Where(e => e.Name.LocalName == name).Select(e => e.Value.Trim())
                .Concat(item.Attributes().Where(a => a.Name.LocalName == name).Select(a => a.Value.Trim()));

        private static string[] Names(XElement item, string attribute) => item.Attribute(attribute)?.Value
            .Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries) ?? [];

        /// <summary>All places that a path can mean, for example one per configuration.</summary>
        private (IReadOnlyList<string> Paths, string? Missing) Places(SourceFile file, string path)
        {
            var frameworks = (_properties.GetValueOrDefault("TargetFrameworks") ?? _project.Framework)
                .Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);
            var paths = new List<string>();
            string? missing = null;
            foreach (var configuration in Configurations)
            {
                foreach (var framework in frameworks.DefaultIfEmpty(""))
                {
                    var pinned = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase) { ["Configuration"] = configuration };
                    if (framework != "")
                        pinned["TargetFramework"] = framework;
                    var expanded = Expand(file, path, pinned);
                    missing ??= expanded.Missing;
                    if (expanded.Missing is null)
                        paths.Add(Paths.Join(_file.Folder, expanded.Text));
                }
            }
            return ([.. paths.Distinct()], missing);
        }

        private void Compile(SourceFile file, XElement item, bool? condition)
        {
            foreach (var pattern in Names(item, "Remove"))
            {
                var path = Expand(file, pattern);
                if (path.Missing is not null || condition is null)
                    _project.KnowsItsCode = false;
                else
                    _project.Code.ExceptWith(_reader._files.Match(Paths.Join(_file.Folder, path.Text)));
            }
            var excluded = Names(item, "Exclude").Select(e => Expand(file, e)).Where(e => e.Missing is null)
                .SelectMany(e => _reader._files.Match(Paths.Join(_file.Folder, e.Text))).ToHashSet();
            foreach (var pattern in Names(item, "Include"))
            {
                var path = Expand(file, pattern);
                if (path.Missing is { } missing)
                {
                    _project.KnowsItsCode = false;
                    Report(file, item, "unresolved_property", $"the path of a file to compile uses {missing}");
                    continue;
                }
                var full = Paths.Join(_file.Folder, path.Text);
                var found = _reader._files.Match(full).Where(CSharpAnalyzer.IsCode).ToList();
                _project.Code.UnionWith(found.Where(f => !excluded.Contains(f)));
                var isGenerated = full.Contains("/obj/", StringComparison.OrdinalIgnoreCase);
                if (found.Count == 0 && !isGenerated && condition == true && !full.Contains('*'))
                    Report(file, item, "not_found", $"{Paths.Last(full)}; the file to compile is not in any source");
            }
        }
    }

    private SourceFile? Above(string folder, string name) => _files.Above(folder, name);

    /// <summary>Code in a folder and all folders in it. Files are sorted by path.</summary>
    private IEnumerable<SourceFile> Below(string prefix)
    {
        var (low, high) = (0, _files.Code.Count);
        while (low < high)
        {
            var middle = (low + high) / 2;
            if (string.CompareOrdinal(_files.Code[middle].FullPath, prefix) < 0)
                low = middle + 1;
            else
                high = middle;
        }
        return _files.Code.Skip(low).TakeWhile(f => f.FullPath.StartsWith(prefix, StringComparison.Ordinal));
    }
}
