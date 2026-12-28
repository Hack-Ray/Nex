using System.Collections.Concurrent;
using System.Reflection.Metadata;
using System.Text.RegularExpressions;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.Text;
using Nex.Worker;

namespace Nex.CSharp;

/// <summary>
/// The code of one project, or all code of a source that belongs to no project.
/// </summary>
internal sealed class Unit(string? source, Project? project, string? package, IReadOnlyList<SourceFile> files)
{
    /// <summary>ID of the source.</summary>
    public string? Source { get; } = source;

    public Project? Project { get; } = project;

    /// <summary>The assembly. Null for code without a project.</summary>
    public string? Package { get; } = package;

    public IReadOnlyList<SourceFile> Files { get; } = files;
    public Dictionary<SourceFile, SyntaxTree> Trees { get; } = [];

    /// <summary>Projects that a path leads to, directly or through others, and this one.</summary>
    public HashSet<Unit> Confirmed { get; } = [];
    public List<(Unit Unit, bool ByPath)> Units { get; } = [];
    public List<SourceFile> Libraries { get; } = [];

    /// <summary>Something that the code uses is in no source.</summary>
    public bool IsIncomplete { get; set; } = project is null;

    /// <summary>First parts of the names of packages. Their namespaces usually start like that.</summary>
    public HashSet<string> Packages { get; } = new(StringComparer.OrdinalIgnoreCase);

    public CSharpCompilation Compilation { get; set; } = null!;

    public override string ToString() => Package ?? "";
}

/// <summary>All projects of all sources and how they are connected.</summary>
internal sealed partial class Solution
{
    private readonly FileTable _files;
    private readonly Dictionary<SourceFile, Unit> _byProject = [];
    private readonly Dictionary<string, List<Unit>> _byAssembly = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, List<Unit>> _byPackage = new(StringComparer.OrdinalIgnoreCase);
    private readonly ConcurrentDictionary<SourceFile, string?> _identities = [];
    private readonly Dictionary<SourceFile, MetadataReference?> _libraries = [];
    private readonly Dictionary<Compilation, Unit> _byCompilation = [];
    private readonly Dictionary<SyntaxTree, (Unit Unit, SourceFile File)> _byTree = [];
    private readonly ConcurrentDictionary<SyntaxTree, SemanticModel> _models = [];
    private readonly Results _results;

    public Solution(FileTable files, Results results)
    {
        _files = files;
        _results = results;
        Units = CreateUnits();
        foreach (var unit in Units.Where(u => u.Project is not null))
            results.Try(unit.Project!.File, () => Link(unit, unit.Project));
        var used = Units.SelectMany(u => u.Libraries).ToHashSet();
        foreach (var library in files.All.Where(f => f.Is(".dll")))
            results.Try(library, () => LinkLibrary(library, used.Contains(library)));
        foreach (var unit in Units)
            Confirm(unit);
        Parse();
        foreach (var unit in Units)
            Compile(unit, []);
        Members = new Members(this);
        foreach (var unit in Units)
        {
            // These apply to every file of the project.
            foreach (var tree in unit.Compilation.SyntaxTrees.Where(t => !unit.IsIncomplete
                && t.GetCompilationUnitRoot().Usings.Any(u => u.GlobalKeyword != default)))
            {
                if (!results.Try(File(tree) ?? Owner(unit), () => unit.IsIncomplete = HasUnknownUsing(unit, unit.Compilation.GetSemanticModel(tree))))
                    unit.IsIncomplete = true;
            }
        }
    }

    /// <summary>The file that gets the gaps of a whole unit.</summary>
    public static SourceFile Owner(Unit unit) => unit.Project?.File ?? unit.Files[0];

    public Members Members { get; }

    /// <summary>Whether a file imports a namespace that neither the sources nor a package explain.</summary>
    public static bool HasUnknownUsing(Unit unit, SemanticModel model)
    {
        foreach (var directive in model.SyntaxTree.GetRoot().DescendantNodes(n => n is CompilationUnitSyntax or BaseNamespaceDeclarationSyntax)
            .OfType<UsingDirectiveSyntax>())
        {
            var name = directive.NamespaceOrType.ToString().Replace("global::", "");
            if (model.GetSymbolInfo(directive.NamespaceOrType).Symbol is null
                && !Platform.IsWellKnown(name)
                && !unit.Packages.Contains(name.Split('.')[0]))
                return true;
        }
        return false;
    }

    public IReadOnlyList<Unit> Units { get; }

    /// <summary>What the settings declare to run SQL.</summary>
    public IReadOnlyList<SqlCall> SqlCalls { get; init; } = [];

    /// <summary>Simple names of all methods and types in any source.</summary>
    public HashSet<string> MethodNames { get; } = [];
    public HashSet<string> TypeNames { get; } = [];

    /// <param name="user">The project that sees the assembly, possibly adapted to its own references.</param>
    public Unit? Of(IAssemblySymbol assembly, Unit user) => assembly is ISourceAssemblySymbol source
        ? _byCompilation.GetValueOrDefault(source.Compilation)
        : user.Compilation.GetMetadataReference(assembly) is CompilationReference { Compilation: var other }
            ? _byCompilation.GetValueOrDefault(other)
            : null;

    public IReadOnlyList<Unit> Builders(string assembly) => _byAssembly.GetValueOrDefault(assembly) ?? [];

    /// <summary>For declarations in other files, also of another project.</summary>
    public SemanticModel Model(SyntaxTree tree) =>
        _models.GetOrAdd(tree, t => _byTree[t].Unit.Compilation.GetSemanticModel(t));

    // ---- Declared types ------------------------------------------------------------------

    /// <summary>
    /// A model that also knows the types of <see cref="SqlCalls"/> whose library is missing, so
    /// that the compiler tells what a name means and which type a value has. They have no
    /// members. Nothing but the search for declared calls uses it.
    /// </summary>
    public SemanticModel DeclaredModel(SyntaxTree tree) =>
        _declaredModels.GetOrAdd(tree, t => WithDeclared(_byTree[t].Unit).GetSemanticModel(t));

    private readonly ConcurrentDictionary<SyntaxTree, SemanticModel> _declaredModels = [];
    private readonly ConcurrentDictionary<Unit, Lazy<CSharpCompilation>> _withDeclared = [];
    private readonly ConcurrentDictionary<string, MetadataReference> _declaredTypes = [];

    private CSharpCompilation WithDeclared(Unit unit) => _withDeclared.GetOrAdd(unit, u => new(() =>
    {
        // Without a namespace nothing tells where the type would be.
        var missing = SqlCalls.Select(c => c.Type).Where(t => t.Contains('.')).Distinct()
            .Where(t => !Prefixes(t).Any(p => Enumerable.Range(0, MaxArity + 1).Any(n => !u.Compilation.GetTypesByMetadataName(n == 0 ? p : $"{p}`{n}").IsEmpty)))
            .Order(StringComparer.Ordinal).ToList();
        // `Shop.Outer.Sql` is inside of `Shop.Outer` if that is declared too.
        var outer = missing.Where(t => !Prefixes(t).Skip(1).Any(missing.Contains))
            .Select(t => string.Join(' ', missing.Where(n => n == t || n.StartsWith(t + ".", StringComparison.Ordinal))));
        // Projects never use each other in a circle here.
        var references = u.Compilation.References.Select(r => r is CompilationReference { Compilation: var other } && _byCompilation.TryGetValue(other, out var used)
            ? WithDeclared(used).ToMetadataReference(r.Properties.Aliases, r.Properties.EmbedInteropTypes) : r);
        return u.Compilation.WithReferences([.. references, .. outer.Select(t => _declaredTypes.GetOrAdd(t, Declare))]);
    })).Value;

    /// <summary>`Shop.Outer.Sql` can also be a class inside of `Shop.Outer`. Then it is not missing.</summary>
    private static IEnumerable<string> Prefixes(string type)
    {
        for (var end = type.Length; end > 0; end = type.LastIndexOf('.', end - 1))
            yield return type[..end];
    }

    /// <summary>The settings have no type arguments, so `Shop.Repository` is also `Shop.Repository&lt;T&gt;`.</summary>
    private const int MaxArity = 4;

    /// <summary>What the names of the assemblies with declared types start with.</summary>
    public const string DeclaredAssembly = "nex.declared.";

    /// <param name="types">The name of a class, and after spaces those of classes inside of it.</param>
    private static MetadataReference Declare(string types)
    {
        var all = types.Split(' ');
        var end = all[0].LastIndexOf('.');
        var inner = all.Skip(1).Select(t => t[(all[0].Length + 1)..].Split('.')).ToList();
        var code = $"namespace {string.Join('.', all[0][..end].Split('.').Select(p => "@" + p))} {{ {Classes(all[0][(end + 1)..], inner)} }}";
        return CSharpCompilation.Create(DeclaredAssembly + all[0], [CSharpSyntaxTree.ParseText(code)], Platform.Framework,
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary)).ToMetadataReference();

        static string Classes(string name, IEnumerable<string[]> inner)
        {
            var members = inner.GroupBy(path => path[0], path => path[1..]).Select(g => Classes(g.Key, g.Where(path => path.Length > 0)));
            var forms = Enumerable.Range(1, MaxArity).Select(n => $"public class @{name}<{string.Join(", ", Enumerable.Range(0, n).Select(i => $"T{i}"))}> {{ }}");
            return $"public class @{name} {{ {string.Concat(members)} }} {string.Concat(forms)}";
        }
    }

    public SourceFile? File(SyntaxTree tree) => _byTree.GetValueOrDefault(tree).File;

    // ---- Projects ------------------------------------------------------------------------

    private List<Unit> CreateUnits()
    {
        var reader = new ProjectReader(_files, _results);
        var projects = _files.All.Where(f => f.Is(".csproj")).Select(reader.Read).ToList();
        // Assembly names ignore case, but nex compares packages exactly.
        var spelling = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (var project in projects.Where(p => p.AssemblyName is not null))
            spelling.TryAdd(project.AssemblyName!, project.AssemblyName!);
        var copies = projects.Where(p => p.AssemblyName is not null)
            .GroupBy(p => (p.File.Source, p.AssemblyName!.ToLowerInvariant()))
            .Where(g => g.Count() > 1).SelectMany(g => g).ToHashSet();

        var units = new List<Unit>();
        foreach (var project in projects)
        {
            // Two programs of a source can have the same name. Keep their code apart.
            var package = project.AssemblyName is null ? project.File.Name
                : copies.Contains(project) ? $"{spelling[project.AssemblyName]} ({project.File.Name})"
                : spelling[project.AssemblyName];
            var code = project.Code.OrderBy(f => f.FullPath, StringComparer.Ordinal).ToList();
            var unit = new Unit(project.File.Source, project, package, code);
            units.Add(unit);
            _byProject[project.File] = unit;
            if (project.AssemblyName is { } assembly)
                Add(_byAssembly, assembly, unit);
            if (project.PackageId is { } id)
                Add(_byPackage, id, unit);
        }

        var used = projects.SelectMany(p => p.Code).ToHashSet();
        var byFolder = projects.ToLookup(p => p.File.Folder);
        var loose = new List<SourceFile>();
        foreach (var file in _files.Code.Where(f => !used.Contains(f)))
        {
            // The nearest project around a file would compile it.
            var folder = file.Folder;
            var near = new List<Project>();
            while (near.Count == 0 && folder.Length > 0)
            {
                near = [.. byFolder[folder]];
                folder = Paths.Parent(folder);
            }
            if (near.Count > 0 && near.All(p => p.KnowsItsCode))
                _results[file].Report(null, "not_compiled", "no project compiles this file; it is not analyzed", 1);
            else
                loose.Add(file);
        }
        units.AddRange(loose.GroupBy(f => f.Source).OrderBy(g => g.Key, StringComparer.Ordinal)
            .Select(g => new Unit(g.Key, null, null, [.. g])));
        return units;

        static void Add(Dictionary<string, List<Unit>> index, string name, Unit unit)
        {
            if (!index.TryGetValue(name, out var all))
                index[name] = all = [];
            all.Add(unit);
        }
    }

    /// <summary>
    /// Decide what each link of a project means. Every known target becomes a relation of the
    /// project: when the target changes, the project may have to be built again.
    /// </summary>
    private void Link(Unit unit, Project project)
    {
        var file = _results[project.File];
        var self = file.Define("project", null, project.File.Name, 1);
        if (project.Content is { } content)
            file.Contains(self, content);
        foreach (var link in project.Links)
        {
            // Relations are reported for the project, at the line that declares them.
            var isImported = link.DeclaredIn != project.File;
            var isNear = link.DeclaredIn.Source == project.File.Source;
            void Report(string code, string detail) =>
                file.Report(self, code, $"{link.Name}{detail}", isImported ? 1 : link.Line);
            void Uses(SourceFile target, string kind) =>
                file.Refer(new Reference(false, self, "BUILD_CANDIDATE", [kind], null, [], target.Name,
                    isImported && !isNear ? 1 : link.Line)
                {
                    Source = target.Source,
                    File = isImported && isNear ? link.DeclaredIn.Name : null,
                });
            if (link.Conditional)
                Report("conditional_reference", " is only used under a condition that nex cannot evaluate");
            if (link.IsPackage)
                unit.Packages.Add(link.Name.Split('.')[0]);
            else if (link.Kind == LinkKind.Reference && Platform.IsWellKnown(link.Name) && !Platform.Has(link.Name))
                project.HasOtherFrameworks = true;

            var targets = new List<SourceFile>();
            var isUnclear = false;
            foreach (var path in link.Paths)
            {
                var extension = link.Kind == LinkKind.Project ? ".csproj" : ".dll";
                var found = _files.Find(path).Where(f => f.Is(extension)).ToList();
                isUnclear |= found.Count > 1;
                targets.AddRange(found);
            }
            if (isUnclear)
            {
                Report("ambiguous", "; several files differ only by case");
                unit.IsIncomplete = true;
                continue;
            }
            foreach (var target in targets)
            {
                Uses(target, link.Kind == LinkKind.Project ? "project" : "library");
                if (!link.InBuild)
                    continue;
                if (link.Kind == LinkKind.Project)
                    unit.Units.Add((_byProject[target], true));
                else
                    unit.Libraries.Add(target);
            }
            if (link.Unknown is { } unknown)
                Report("unresolved_property", $"; its path uses {unknown}");
            if (targets.Count > 0)
            {
                unit.IsIncomplete |= link.Unknown is not null;
                continue;
            }

            // The file is not here, but a project that builds it may be.
            var index = link.Kind == LinkKind.Package ? _byPackage : _byAssembly;
            var builders = link.Kind == LinkKind.Project ? [] :
                (index.GetValueOrDefault(link.Name) ?? []).Where(b => b != unit).ToList();
            switch (builders)
            {
                case [var builder]:
                    Uses(builder.Project!.File, "project");
                    unit.Units.Add((builder, false));
                    break;
                case [var first, ..]:
                    Report("ambiguous", $" may be from {Names(builders)}");
                    // Calls into it are recognized, but stay unconfirmed.
                    unit.Units.Add((first, false));
                    break;
                case [] when link.IsPackage || (link.Paths.Count == 0 && link.Unknown is null && Platform.IsWellKnown(link.Name)):
                    break;
                default:
                    unit.IsIncomplete = true;
                    if (link.Unknown is null)
                    {
                        var kind = link.Kind == LinkKind.Project ? "project" : "library";
                        Report("not_found", $"; the {kind} is not in any source");
                    }
                    break;
            }
        }
        // Then nothing explains an unknown name.
        unit.IsIncomplete |= unit.Packages.Count == 0 && !project.HasOtherFrameworks;
    }

    /// <summary>For people. This worker only knows the IDs of sources, not their names.</summary>
    public static string Names(IReadOnlyList<Unit> units)
    {
        var sources = units.Select(u => u.Source).Distinct().Count();
        return string.Join(" or ", units.Select(u => u.Project!.File.Name).Distinct().Order(StringComparer.Ordinal))
            + (sources > 1 ? $" in {sources} sources" : "");
    }

    /// <summary>A library is a copy of what a project builds, so it changes with the project.</summary>
    private void LinkLibrary(SourceFile library, bool isUsed)
    {
        var file = _results[library];
        var self = file.Define("library", null, library.Name, 1);
        if (!isUsed)
            return;
        if (Identity(library) is not { } name)
        {
            file.Report(self, "unreadable_library", "the file is not a .NET library", 1);
            return;
        }
        var builders = Builders(name);
        if (builders is [{ Project: { } project }])
            file.Refer(new Reference(false, self, "BUILD_CANDIDATE", ["project"], null, [], project.File.Name, 1) { Source = project.File.Source });
        else if (builders.Count > 1)
            file.Report(self, "ambiguous", $"{name} may be from {Names(builders)}", 1);
    }

    /// <summary>The name of an assembly. Nothing in it is loaded or run.</summary>
    private string? Identity(SourceFile library) => _identities.GetOrAdd(library, static file =>
    {
        try
        {
            using var stream = Open(file, FileShare.ReadWrite | FileShare.Delete);
            using var image = new System.Reflection.PortableExecutable.PEReader(stream);
            if (!image.HasMetadata)
                return null;
            var metadata = image.GetMetadataReader();
            return metadata.IsAssembly ? metadata.GetString(metadata.GetAssemblyDefinition().Name) : null;
        }
        catch (Exception error) when (!OwnFiles.IsFailure(error)
            && error is IOException or BadImageFormatException or ArgumentException or InvalidOperationException)
        {
            return null;
        }
    });

    /// <summary>
    /// A library of the user can be gone or locked. The types of those errors also stand for a
    /// library that this worker itself needs, so they become another one.
    /// </summary>
    private static FileStream Open(SourceFile file, FileShare share)
    {
        try
        {
            return new FileStream(file.RealPath!, FileMode.Open, FileAccess.Read, share);
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException or ArgumentException)
        {
            throw new IOException("the library cannot be opened");
        }
    }

    private static void Confirm(Unit unit)
    {
        var open = new Stack<Unit>([unit]);
        while (open.TryPop(out var next))
        {
            if (unit.Confirmed.Add(next))
            {
                foreach (var (target, byPath) in next.Units.Where(u => u.ByPath))
                    open.Push(target);
            }
        }
    }

    // ---- Code ----------------------------------------------------------------------------

    private void Parse()
    {
        var work = Units.SelectMany(u => u.Files.Select(f => (Unit: u, File: f))).ToList();
        var options = Units.ToDictionary(u => u, Options);
        var trees = new SyntaxTree[work.Count];
        var names = new ConcurrentBag<(bool IsType, string Name)>();
        Jobs.Run(Enumerable.Range(0, work.Count), i =>
        {
            var (unit, file) = work[i];
            if (!_results.Try(file, () => trees[i] = CSharpSyntaxTree.ParseText(SourceText.From(file.Text), options[unit], file.FullPath)))
                trees[i] = CSharpSyntaxTree.ParseText("", options[unit], file.FullPath);
            foreach (var node in trees[i].GetRoot().DescendantNodes(n => n is not StatementSyntax and not ExpressionSyntax))
            {
                switch (node)
                {
                    case BaseTypeDeclarationSyntax type:
                        names.Add((true, type.Identifier.ValueText));
                        break;
                    case MethodDeclarationSyntax method:
                        names.Add((false, method.Identifier.ValueText));
                        break;
                }
            }
        });
        for (var i = 0; i < work.Count; i++)
        {
            work[i].Unit.Trees[work[i].File] = trees[i];
            _byTree[trees[i]] = work[i];
        }
        foreach (var (isType, name) in names)
            (isType ? TypeNames : MethodNames).Add(name);
    }

    private static CSharpParseOptions Options(Unit unit)
    {
        var project = unit.Project;
        var symbols = (project?.Constants ?? "").Split((char[])[';', ',', ' '], StringSplitOptions.RemoveEmptyEntries)
            .Concat(project is null ? [] : Symbols(project.Framework))
            .Where(SyntaxFacts.IsValidIdentifier).Distinct();
        // `field` means something else in C# 14, so newer rules are not used without a reason.
        var isNew = project is not null
            && (project.LanguageVersion.ToLowerInvariant() is "preview" or "latest" or "14" or "14.0"
                || (NetVersion().Match(project.Framework) is { Success: true } net && int.Parse(net.Groups[1].Value) >= 10));
        return new CSharpParseOptions(
            isNew ? LanguageVersion.Preview : LanguageVersion.Latest, DocumentationMode.None, SourceCodeKind.Regular, symbols);
    }

    private static readonly string[] ClassicVersions =
        ["20", "35", "40", "45", "451", "452", "46", "461", "462", "47", "471", "472", "48", "481"];

    /// <summary>The symbols that the SDK defines for `#if`.</summary>
    private static IEnumerable<string> Symbols(string framework)
    {
        framework = framework.ToLowerInvariant();
        var version = framework.StartsWith("net") ? framework[3..] : "";
        if (Array.IndexOf(ClassicVersions, version) is >= 0 and var index)
        {
            return ClassicVersions.Take(index + 1).Select(v => $"NET{v}_OR_GREATER").Append("NETFRAMEWORK").Append($"NET{version}");
        }
        if (NetVersion().Match(framework) is { Success: true } net)
        {
            var major = Math.Min(int.Parse(net.Groups[1].Value), 99);
            var symbols = Enumerable.Range(5, Math.Max(major - 4, 0)).Select(v => $"NET{v}_0_OR_GREATER").ToList();
            symbols.AddRange(["NET", $"NET{major}_{net.Groups[2].Value}", "NETCOREAPP", "NETCOREAPP3_1_OR_GREATER"]);
            if (framework.Contains("-windows"))
                symbols.Add("WINDOWS");
            return symbols;
        }
        if (OldVersion().Match(framework) is { Success: true } old)
        {
            var name = old.Groups[1].Value.ToUpperInvariant();
            var minor = int.Parse(old.Groups[3].Value);
            return Enumerable.Range(0, Math.Min(minor, 99) + 1).Select(m => $"{name}{old.Groups[2].Value}_{m}_OR_GREATER")
                .Append(name).Append($"{name}{old.Groups[2].Value}_{minor}");
        }
        return [];
    }

    [GeneratedRegex(@"^net([0-9]{1,2})\.([0-9]{1,2})", RegexOptions.IgnoreCase)]
    private static partial Regex NetVersion();

    [GeneratedRegex(@"^(netstandard|netcoreapp)([0-9])\.([0-9]{1,2})$")]
    private static partial Regex OldVersion();

    private void Compile(Unit unit, HashSet<Unit> active)
    {
        if (unit.Compilation is not null)
            return;
        active.Add(unit);
        var references = new List<MetadataReference>(Platform.Framework);
        references.AddRange(Platform.ProviderReferences(_byAssembly.ContainsKey));
        var names = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        if (unit.Project?.AssemblyName is { } own)
            names.Add(own);
        // The nearest one wins when several have the same name.
        var open = new Queue<Unit>([unit]);
        var seen = new HashSet<Unit> { unit };
        while (open.TryDequeue(out var next))
        {
            foreach (var library in next.Libraries)
            {
                if (Identity(library) is not { } name)
                    unit.IsIncomplete = true;
                else if (!Platform.Has(name) && names.Add(name))
                {
                    if (Library(library) is { } reference)
                        references.Add(reference);
                    else
                        unit.IsIncomplete = true;
                }
            }
            foreach (var (target, _) in next.Units)
            {
                if (!seen.Add(target))
                    continue;
                if (active.Contains(target))
                {
                    // Two projects that use each other's libraries. Neither comes first.
                    unit.IsIncomplete = true;
                    continue;
                }
                // Its code is there, but not under a name that anything could use.
                unit.IsIncomplete |= target.Project!.AssemblyName is null;
                if (target.Project!.AssemblyName is { } name && names.Add(name))
                {
                    Compile(target, active);
                    references.Add(target.Compilation.ToMetadataReference());
                }
                open.Enqueue(target);
            }
        }
        active.Remove(unit);

        var trees = unit.Files.Select(f => unit.Trees[f]).ToList();
        var named = Friends(trees).Concat(unit.Project?.Friends ?? []).Select(f => f.Split(',')[0]).ToList();
        if (unit.Project is { } project && project.GlobalUsings.Count + named.Count > 0)
        {
            // The SDK writes both into files of its own.
            var usings = project.GlobalUsings.Select(u => $"global using {u};\n");
            var friends = named.Select(f =>
                $"[assembly: System.Runtime.CompilerServices.InternalsVisibleTo({SymbolDisplay.FormatLiteral(f, quote: true)})]\n");
            trees.Add(CSharpSyntaxTree.ParseText(string.Concat(usings.Concat(friends)), Options(unit)));
        }
        var other = $"nex.code.{_byCompilation.Count}";
        CSharpCompilation Create(string name, IEnumerable<SyntaxTree> code) => CSharpCompilation.Create(name, code, references,
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary, allowUnsafe: true, concurrentBuild: false));
        if (!_results.Try(Owner(unit), () => unit.Compilation = Create(unit.Project?.AssemblyName ?? other, trees)))
        {
            unit.Compilation = Create(other, []);
            unit.IsIncomplete = true;
        }
        _byCompilation[unit.Compilation!] = unit;
    }

    /// <summary>
    /// What `InternalsVisibleTo("Tests, PublicKey=...")` names. No compilation here is signed,
    /// so the names count without their keys.
    /// </summary>
    private static IEnumerable<string> Friends(IEnumerable<SyntaxTree> trees) =>
        from tree in trees
        from list in tree.GetCompilationUnitRoot().AttributeLists
        from attribute in list.Attributes
        where attribute.Name.ToString().Split('.')[^1] is "InternalsVisibleTo" or "InternalsVisibleToAttribute"
        let text = attribute.ArgumentList?.DescendantTokens().FirstOrDefault(t => t.IsKind(SyntaxKind.StringLiteralToken)).ValueText
        where text is not null && text.Contains(',')
        select text;

    /// <summary>Null when the file cannot be opened, for example because a build replaces it.</summary>
    private MetadataReference? Library(SourceFile file)
    {
        if (!_libraries.TryGetValue(file, out var reference))
        {
            _results.Try(file, () =>
            {
                using var stream = Open(file, FileShare.Read);
                reference = MetadataReference.CreateFromStream(stream, filePath: file.RealPath);
            });
            _libraries[file] = reference;
        }
        return reference;
    }
}
