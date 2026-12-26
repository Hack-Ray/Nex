using System.Globalization;
using System.Text.RegularExpressions;
using System.Xml;
using System.Xml.Linq;
using Nex.Worker;

namespace Nex.CSharp;

internal enum LinkKind
{
    /// <summary>A library or the name of an assembly.</summary>
    Reference,
    Project,
    Package,
}

/// <summary>What a project says it uses.</summary>
/// <param name="Paths">Where it may be. Several when that depends on how somebody builds.</param>
/// <param name="Unknown">The property without which the path cannot be told.</param>
/// <param name="Undefined">No file defines that property, at least not for this configuration.</param>
/// <param name="InBuild">False when the project does not compile against it.</param>
internal sealed record Link(
    LinkKind Kind, string Name, IReadOnlyList<string> Paths, string? Unknown, bool Undefined, bool Conditional, bool InBuild,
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

    /// <summary>Assemblies that may use what is internal.</summary>
    public List<string> Friends { get; } = [];
    public HashSet<SourceFile> Code { get; } = [];

    /// <summary>The project file and all files that it imports, in any configuration.</summary>
    public List<SourceFile> Inputs { get; } = [file];

    /// <summary>Hash of all inputs. Null when they are not completely known.</summary>
    public string? Content { get; set; }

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
    /// <summary>What gets installed, not what a developer debugs.</summary>
    private static readonly Build Usual = new("Release", "AnyCPU", null);

    /// <summary>Real project files are far smaller. These limits only stop broken ones.</summary>
    private const int MaxFile = 4 * 1024 * 1024;
    private const int MaxDepth = 100;
    private const int MaxWork = 64 * 1024 * 1024;
    private const int MaxBuilds = 64;

    private static readonly string[] ImplicitUsings =
    [
        "System", "System.Collections.Generic", "System.IO", "System.Linq", "System.Net.Http",
        "System.Threading", "System.Threading.Tasks",
    ];

    private readonly Dictionary<SourceFile, XElement?> _documents = [];
    private readonly FileTable _files;
    private readonly Results _results;
    private readonly Dictionary<string, HashSet<string>> _solutions;

    public ProjectReader(FileTable files, Results results)
    {
        _files = files;
        _results = results;
        _solutions = Solutions(files);
    }

    /// <summary>
    /// Code is compiled for one configuration and framework. But a library belongs to the
    /// project when any of them uses it, so its references are read for all.
    /// </summary>
    public Project Read(SourceFile file)
    {
        var project = new Project(file);
        var links = new Dictionary<object, Link>();
        if (_results.Try(file, () => Read(project, links)))
        {
            // Some names of configurations and platforms never belong together. A property
            // that is only missing there tells nothing.
            project.Content = Hash(project.Inputs);
            project.Links.AddRange(links.Values.Select(l => l.Undefined && l.Paths.Count > 0 ? l with { Unknown = null } : l));
            return project;
        }
        // Its code may still be read without the project.
        return new Project(file) { KnowsItsCode = false };
    }

    private string Hash(IEnumerable<SourceFile> files)
    {
        using var hash = new Tokens();
        foreach (var file in files)
        {
            if (Document(file) is { } root)
                Add(root);
            else
                hash.Add(file.Text);
        }
        return hash.Finish();

        void Add(XElement element)
        {
            hash.Add(element.Name.LocalName);
            foreach (var attribute in element.Attributes())
                hash.Add($"{attribute.Name.LocalName}={attribute.Value}");
            foreach (var node in element.Nodes())
            {
                if (node is XElement child)
                    Add(child);
                else if (node is XText { Value: var text } && !string.IsNullOrWhiteSpace(text))
                    hash.Add(text.Trim());
            }
            hash.Add("");
        }
    }

    private void Read(Project project, Dictionary<object, Link> links)
    {
        var known = new Builds();
        var main = new Evaluation(this, project, known, Usual);
        var frameworks = main.Frameworks;
        if (frameworks.Length > 0)
            main = new Evaluation(this, project, known, Usual with { Framework = frameworks[0] });
        main.Describe();
        main.AddItems(links, onlyLinks: false);
        var done = new HashSet<Build> { main.Build };
        // Each of them can reveal the names of more configurations.
        while (known.All(frameworks).FirstOrDefault(b => !done.Contains(b)) is { } next)
        {
            if (done.Count == MaxBuilds)
            {
                Report(project.File, "conditional_reference", "the project has too many configurations to read its references for all", 1);
                break;
            }
            done.Add(next);
            new Evaluation(this, project, known, next).AddItems(links, onlyLinks: true);
        }
    }

    private void Report(SourceFile file, string code, string detail, int line) => _results[file].Report(null, code, detail, line);

    /// <summary>What a developer chooses for each build.</summary>
    private sealed record Build(string Configuration, string Platform, string? Framework);

    /// <summary>The configurations and platforms that the files mention.</summary>
    private sealed class Builds
    {
        private readonly List<string> _configurations = [Usual.Configuration, "Debug"];
        private readonly List<string> _platforms = [Usual.Platform];

        public IEnumerable<Build> All(string[] frameworks) =>
            from framework in frameworks.DefaultIfEmpty()
            from platform in _platforms
            from configuration in _configurations
            select new Build(configuration, platform, framework);

        /// <summary>`'$(Configuration)|$(Platform)' == 'Debug|x64'` and simpler ones.</summary>
        public void Compared(string left, string right)
        {
            var (names, values) = left.Contains("$(") ? (left, right) : (right, left);
            var (name, value) = (names.Split('|'), values.Split('|'));
            for (var i = 0; name.Length == value.Length && i < name.Length; i++)
            {
                if (name[i].Trim().Equals("$(Configuration)", StringComparison.OrdinalIgnoreCase))
                    Add(_configurations, value[i]);
                else if (name[i].Trim().Equals("$(Platform)", StringComparison.OrdinalIgnoreCase))
                    Add(_platforms, value[i]);
            }
        }

        public void Listed(string? configurations, string? platforms)
        {
            foreach (var name in (configurations ?? "").Split(';'))
                Add(_configurations, name);
            foreach (var name in (platforms ?? "").Split(';'))
                Add(_platforms, name);
        }

        private static void Add(List<string> names, string name)
        {
            name = name.Trim();
            // More are never read.
            if (name != "" && !name.Contains("$(") && names.Count <= MaxBuilds && !names.Contains(name, StringComparer.OrdinalIgnoreCase))
                names.Add(name);
        }
    }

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
        _results.Try(file, () => root = Parse(file));
        return _documents[file] = root;
    }

    private XElement? Parse(SourceFile file)
    {
        if (file.Text.Length > MaxFile)
            throw new LimitException("the project file is too large");
        try
        {
            var settings = new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null };
            using (var reader = XmlReader.Create(new StringReader(file.Text), settings))
            {
                while (reader.Read())
                {
                    if (reader.Depth > MaxDepth)
                        throw new LimitException("the project file is nested too deeply");
                }
            }
            using var again = XmlReader.Create(new StringReader(file.Text), settings);
            var root = XDocument.Load(again, LoadOptions.SetLineInfo).Root;
            if (root?.Name.LocalName == "Project")
                return root;
            Report(file, "parse_error", "this is not a project file", 1);
        }
        catch (XmlException error)
        {
            // The message could quote the file.
            Report(file, "parse_error", "the project file is not valid XML", Math.Max(error.LineNumber, 1));
        }
        return null;
    }

    [GeneratedRegex("""["']([^"'\r\n]+\.csproj)["']""", RegexOptions.IgnoreCase)]
    private static partial Regex ListedProject();

    // No backtracking in these two: the text of a project decides how long they take.
    [GeneratedRegex(@"\$\(([^()]*(?:\((?:[^()]|\([^()]*\))*\)[^()]*)*)\)", RegexOptions.NonBacktracking)]
    private static partial Regex Property();

    [GeneratedRegex(@"GetPathOfFileAbove\(\s*'?([^',()]+?)'?\s*(?:,|\))", RegexOptions.IgnoreCase | RegexOptions.NonBacktracking)]
    private static partial Regex FileAbove();

    [GeneratedRegex(@"%([0-9a-fA-F]{2})")]
    private static partial Regex Escape();

    [GeneratedRegex(@"^\w+$")]
    private static partial Regex Word();

    /// <summary>
    /// One project in one configuration. Like MSBuild it reads all properties first and then
    /// all items.
    /// </summary>
    private sealed class Evaluation
    {
        private readonly ProjectReader _reader;
        private readonly SourceFile _file;
        private readonly Project _project;
        private readonly Builds _known;
        private readonly XElement? _root;
        private readonly bool _isSdk;

        /// <summary>The only configuration that certainly exists.</summary>
        private readonly bool _isMain;
        private readonly HashSet<SourceFile> _imported = [];
        private readonly List<(SourceFile File, XElement Group, bool? Applies)> _items = [];
        private readonly List<(object Key, Link Link)> _links = [];
        private readonly List<(SourceFile File, string Code, string Detail, int Line)> _reports = [];

        /// <summary>Null when the value depends on something unknown.</summary>
        private readonly Dictionary<string, string?> _properties = new(StringComparer.OrdinalIgnoreCase);

        /// <summary>Properties that the build sets, so that no file can.</summary>
        private readonly HashSet<string> _fixed = new(StringComparer.OrdinalIgnoreCase) { "Configuration" };
        private int _depth;
        private long _work;

        public Evaluation(ProjectReader reader, Project project, Builds known, Build build)
        {
            var file = project.File;
            _reader = reader;
            _file = file;
            _project = project;
            _known = known;
            Build = build;
            _isMain = build.Configuration == Usual.Configuration && build.Platform == Usual.Platform;
            _properties["MSBuildProjectName"] = Paths.WithoutExtension(file.Name);
            _properties["MSBuildProjectFile"] = Paths.Last(file.Name);
            _properties["MSBuildProjectExtension"] = ".csproj";
            _properties["MSBuildProjectDirectory"] = file.Folder;
            _properties["MSBuildProjectFullPath"] = file.FullPath;
            _properties["Configuration"] = build.Configuration;
            _properties["Platform"] = build.Platform;
            _properties["DefineConstants"] = "TRACE";
            if (build.Platform != Usual.Platform)
                _fixed.Add("Platform");
            if (build.Framework is not null)
            {
                _properties["TargetFramework"] = build.Framework;
                _fixed.Add("TargetFramework");
            }
            if (reader._solutions.GetValueOrDefault(file.FullPath) is { Count: 1 } folders)
                _properties["SolutionDir"] = folders.Single() + "/";

            _root = reader.Document(file);
            if (_root is null)
                return;
            bool Imports(string name) => _root.Elements().Any(e => e.Name.LocalName == "Import"
                && (e.Attribute("Project")?.Value.EndsWith(name, StringComparison.OrdinalIgnoreCase) ?? false));
            _isSdk = _root.Attribute("Sdk") is not null
                || _root.Elements().Any(e => e.Name.LocalName is "Sdk" || e.Attribute("Sdk") is not null);
            if (_isSdk || Imports("Microsoft.Common.props"))
                Import(reader.Above(file.Folder, "Directory.Build.props"));
            Properties(file, _root);
            if (_isSdk || Imports("Microsoft.CSharp.targets"))
                Import(reader.Above(file.Folder, "Directory.Build.targets"));
            if (Setting("AssemblyName", "") == "")
                _properties["AssemblyName"] = _properties["MSBuildProjectName"];
            known.Listed(Setting("Configurations", null), Setting("Platforms", null));
        }

        public Build Build { get; }

        /// <summary>All targets, when the project is built once for each.</summary>
        public string[] Frameworks => Setting("TargetFramework", "") == "" ? Split(Setting("TargetFrameworks", null)) : [];

        /// <summary>What applies to the whole project.</summary>
        public void Describe()
        {
            if (_root is null)
            {
                _project.KnowsItsCode = false;
                return;
            }
            _project.AssemblyName = Setting("AssemblyName", null);
            _project.PackageId = Setting("PackageId", _project.AssemblyName);
            _project.LanguageVersion = Setting("LangVersion", "") ?? "";
            _project.Constants = Setting("DefineConstants", "") ?? "";
            _project.Framework = (Setting("TargetFramework", "") ?? "").Trim();
            if (_project.AssemblyName is null)
                Report(_file, _root, "unresolved_property", "the name of the assembly uses an unknown property");
            var sdk = _root.Attribute("Sdk")?.Value.Split('/')[0];
            _project.HasOtherFrameworks = (_isSdk && !"Microsoft.NET.Sdk".Equals(sdk, StringComparison.OrdinalIgnoreCase))
                || IsOn("UseWPF", "true") || IsOn("UseWindowsForms", "true");
            if (IsOn("ImplicitUsings", "enable"))
                _project.GlobalUsings.AddRange(ImplicitUsings);
            if (_isSdk && !IsOff("EnableDefaultItems") && !IsOff("EnableDefaultCompileItems"))
                AddDefaultCode();
        }

        /// <summary>Links of several configurations that one item declares become one.</summary>
        public void AddItems(Dictionary<object, Link> links, bool onlyLinks)
        {
            foreach (var (file, group, applies) in _items)
            {
                foreach (var item in group.Elements())
                {
                    if (!onlyLinks || item.Name.LocalName is "Reference" or "ProjectReference" or "PackageReference" or "FrameworkReference")
                        Item(file, item, applies);
                }
            }
            _reports.ForEach(r => _reader.Report(r.File, r.Code, r.Detail, r.Line));
            foreach (var (key, link) in _links)
            {
                links[key] = !links.TryGetValue(key, out var other) ? link : other with
                {
                    Paths = [.. other.Paths.Union(link.Paths)],
                    Unknown = other.Unknown ?? link.Unknown,
                    Undefined = (other.Unknown is null || other.Undefined) && (link.Unknown is null || link.Undefined),
                    Conditional = other.Conditional && link.Conditional,
                    InBuild = other.InBuild || link.InBuild,
                };
            }
        }

        /// <summary>A few short texts can make very long ones, and use them very often.</summary>
        private void Work(int characters)
        {
            _work += characters + 16;
            if (_work > MaxWork)
                throw new LimitException("the properties and items of the project are too large");
        }

        private static string[] Split(string? list) =>
            (list ?? "").Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries);

        private IEnumerable<SourceFile> Match(string path)
        {
            if (Glob.IsPattern(path))
                Work(_reader._files.All.Count / 8);
            return _reader._files.Match(path);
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
            _reports.Add((file, code, detail, Line(at)));

        private static int Line(XObject at) => Math.Max(((IXmlLineInfo)at).LineNumber, 1);

        // ---- Properties ------------------------------------------------------------------

        private void Import(SourceFile? file)
        {
            if (file is null || !_imported.Add(file))
                return;
            if (!_project.Inputs.Contains(file))
                _project.Inputs.Add(file);
            if (_reader.Document(file) is not { } root)
                return;
            if (++_depth > MaxDepth)
                throw new LimitException("the imports of the project are nested too deeply");
            Properties(file, root);
            _depth--;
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
            if (_fixed.Contains(name))
                return;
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
                if (!IsToolProperty(missing) && (_isMain || !path.Undefined))
                    Report(file, import, "unresolved_property", $"the path of an imported file uses {missing}");
                return;
            }
            var found = Match(Paths.Join(file.Folder, path.Text)).ToList();
            foreach (var one in found)
                Import(one);
            var isPackage = path.Text.Contains("packages", StringComparison.OrdinalIgnoreCase);
            if (found.Count == 0 && condition == true && !isPackage && !Glob.IsPattern(path.Text))
                Report(file, import, "not_found", "an imported project file is not in any source");
        }

        private static bool IsToolProperty(string name) =>
            name.StartsWith("$(MSBuild", StringComparison.OrdinalIgnoreCase)
            || name.StartsWith("$(VS", StringComparison.OrdinalIgnoreCase)
            || name.StartsWith("$(NuGet", StringComparison.OrdinalIgnoreCase)
            || name.StartsWith("$(VisualStudio", StringComparison.OrdinalIgnoreCase);

        private static bool? Both(bool? a, bool? b) =>
            a == false || b == false ? false : a == true && b == true ? true : null;

        private bool? Holds(SourceFile file, XElement element)
        {
            if (element.Attribute("Condition")?.Value is not { } condition)
                return true;
            Work(condition.Length);
            return Condition.Evaluate(condition, text =>
            {
                var value = Expand(file, text);
                return new Condition.Operand(value.Text, value.Undefined, value.Missing is not null && !value.Undefined);
            }, path =>
            {
                if (_reader._files.Find(Paths.Join(file.Folder, path)).Count > 0)
                    return true;
                // Folders and files of other types exist without being known here.
                return CSharpAnalyzer.IsKnownType(path) ? false : null;
            }, _known.Compared);
        }

        /// <param name="Text">The value, where unknown parts are empty.</param>
        /// <param name="Missing">The first unknown part, for people.</param>
        /// <param name="Undefined">Whether all unknown parts are properties that no file defines.</param>
        private readonly record struct Expanded(string Text, string? Missing, bool Undefined);

        private Expanded Expand(SourceFile file, string text)
        {
            Work(text.Length);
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
                if (OwnProperty(file, name) is { } own)
                {
                    Work(own.Length);
                    return own;
                }
                if (_properties.TryGetValue(name, out var value))
                {
                    if (value is not null)
                    {
                        Work(value.Length);
                        return value;
                    }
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
            var condition = Both(applies, Both(Holds(file, item.Parent!), Holds(file, item)));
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
                        Add(LinkKind.Package, name, name, []);
                    break;
                case "InternalsVisibleTo" when _isSdk && !IsOff("GenerateAssemblyInfo") && !IsOff("GenerateInternalsVisibleToAttributes"):
                    foreach (var name in Names(item, "Include"))
                        Friend(name);
                    break;
                case "AssemblyAttribute" when _isSdk && !IsOff("GenerateAssemblyInfo")
                    && Names(item, "Include") is ["System.Runtime.CompilerServices.InternalsVisibleTo" or "System.Runtime.CompilerServices.InternalsVisibleToAttribute"]:
                    foreach (var name in Children(item, "_Parameter1"))
                        Friend(name);
                    break;
                case "Using" when item.Attribute("Include")?.Value is { } name:
                    var alias = item.Attribute("Alias")?.Value;
                    var isStatic = "true".Equals(item.Attribute("Static")?.Value, StringComparison.OrdinalIgnoreCase);
                    _project.GlobalUsings.Add((isStatic ? "static " : alias is null ? "" : $"{alias} = ") + name.Trim());
                    break;
            }

            void Friend(string name)
            {
                var friend = Expand(file, name);
                if (friend.Missing is { } missing)
                    Report(file, item, "unresolved_property", $"the name of a friend assembly uses {missing}");
                else
                    _project.Friends.Add(friend.Text);
            }

            void Add(LinkKind link, string include, string name, IReadOnlyList<string> paths,
                string? unknown = null, bool undefined = false, bool inBuild = true, XObject? at = null) =>
                _links.Add(((item, link, include, name), new Link(link, name, paths, unknown, undefined, condition is null, inBuild, file, Line(at ?? item))));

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
                    Add(LinkKind.Reference, include, unknown.Text, [], unknown.Missing, unknown.Undefined);
                    return;
                }
                var (paths, missing, undefined) = Places(file, path);
                if (isPath && Glob.IsPattern(path))
                {
                    foreach (var library in paths.SelectMany(Match).Where(f => f.Is(".dll")))
                        Add(LinkKind.Reference, include, Paths.WithoutExtension(library.Name), [library.FullPath]);
                    if (missing is null)
                        return;
                }
                Add(LinkKind.Reference, include, Expand(file, name).Text, paths, missing, undefined, at: hint);
            }

            void ProjectReference(SourceFile file, XElement item, string include, bool? condition)
            {
                var inBuild = !Children(item, "ReferenceOutputAssembly").Any(v => v.Equals("false", StringComparison.OrdinalIgnoreCase));
                var (paths, missing, undefined) = Places(file, include);
                foreach (var path in paths.DefaultIfEmpty(""))
                {
                    if (Glob.IsPattern(path))
                    {
                        foreach (var project in Match(path).Where(f => f.Is(".csproj")))
                            Add(LinkKind.Project, include, Paths.WithoutExtension(project.Name), [project.FullPath], inBuild: inBuild);
                    }
                    else
                    {
                        Add(LinkKind.Project, include, Paths.WithoutExtension(include), path == "" ? [] : [path], missing, undefined, inBuild);
                    }
                }
            }
        }

        private void Remove(LinkKind kind, string name, bool? condition)
        {
            if (condition == true)
                _links.RemoveAll(l => l.Link.Kind == kind && l.Link.Name.Equals(name.Split(',')[0].Trim(), StringComparison.OrdinalIgnoreCase));
        }

        private static IEnumerable<string> Children(XElement item, string name) =>
            item.Elements().Where(e => e.Name.LocalName == name).Select(e => e.Value.Trim())
                .Concat(item.Attributes().Where(a => a.Name.LocalName == name).Select(a => a.Value.Trim()));

        private static string[] Names(XElement item, string attribute) => Split(item.Attribute(attribute)?.Value);

        /// <summary>The place that a path means, if it is known.</summary>
        private (IReadOnlyList<string> Paths, string? Missing, bool Undefined) Places(SourceFile file, string path)
        {
            var expanded = Expand(file, path);
            return (expanded.Missing is null ? [Paths.Join(_file.Folder, expanded.Text)] : [], expanded.Missing, expanded.Undefined);
        }

        private void Compile(SourceFile file, XElement item, bool? condition)
        {
            foreach (var pattern in Names(item, "Remove"))
            {
                var path = Expand(file, pattern);
                if (path.Missing is not null || condition is null)
                    _project.KnowsItsCode = false;
                else
                    _project.Code.ExceptWith(Match(Paths.Join(_file.Folder, path.Text)));
            }
            var excluded = Names(item, "Exclude").Select(e => Expand(file, e)).Where(e => e.Missing is null)
                .SelectMany(e => Match(Paths.Join(_file.Folder, e.Text))).ToHashSet();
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
                var found = Match(full).Where(CSharpAnalyzer.IsCode).ToList();
                _project.Code.UnionWith(found.Where(f => !excluded.Contains(f)));
                var isGenerated = full.Contains("/obj/", StringComparison.OrdinalIgnoreCase);
                if (found.Count == 0 && !isGenerated && condition == true && !Glob.IsPattern(full))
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
