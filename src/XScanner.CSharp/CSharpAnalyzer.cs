using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using XScanner.Core;

namespace XScanner.CSharp;

public sealed class CSharpAnalyzer
{
    private static readonly HashSet<string> UniDbMethods =
        new(StringComparer.Ordinal) { "GetDataTable", "GetDataSet", "ExecuteSQL", "GetColumn" };

    private readonly StringValueResolver _resolver = new();

    public CSharpAnalysisResult Analyze(string source, string filePath, IEnumerable<MetadataReference>? references = null)
    {
        var tree = CSharpSyntaxTree.ParseText(source, path: filePath);
        var compilation = CSharpCompilation.Create(
            "XScanner.Analysis",
            new[] { tree },
            DefaultReferences().Concat(references ?? Array.Empty<MetadataReference>()),
            new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary));
        return Analyze(tree, compilation.GetSemanticModel(tree, ignoreAccessibility: true));
    }

    public CSharpAnalysisResult Analyze(SyntaxTree tree, SemanticModel model)
    {
        var commands = new List<SqlCommandCandidate>();
        var diagnostics = model.GetDiagnostics()
            .Where(d => d.Severity == DiagnosticSeverity.Error)
            .Select(d => d.ToString()).ToList();

        foreach (var invocation in tree.GetRoot().DescendantNodes().OfType<InvocationExpressionSyntax>())
        {
            var method = model.GetSymbolInfo(invocation).Symbol as IMethodSymbol;
            var sink = GetUniDbSink(invocation, method, model);
            if (sink is null) continue;
            if (invocation.ArgumentList.Arguments.Count == 0) continue;

            var resolved = _resolver.Resolve(invocation.ArgumentList.Arguments[0].Expression, model);
            var position = tree.GetLineSpan(invocation.Span).StartLinePosition;
            commands.Add(new(
                sink,
                resolved.Value,
                resolved.Resolution,
                DatabaseProvider.SqlServer,
                new(tree.FilePath, position.Line + 1, position.Character + 1, position.Line + 1, position.Character + 1),
                resolved.Resolution == ResolutionConfidence.Unresolved ? "SQL command expression could not be resolved." : null));
        }

        return new(commands, diagnostics);
    }

    private static bool IsUniDbSink(IMethodSymbol? method)
    {
        if (method is null || !UniDbMethods.Contains(method.Name)) return false;
        var type = method.ContainingType;
        return type.Name == "UniDBClient" && type.ContainingNamespace.ToDisplayString() == "CheckOne.ClientLib";
    }

    private static string? GetUniDbSink(InvocationExpressionSyntax invocation, IMethodSymbol? method, SemanticModel model)
    {
        if (IsUniDbSink(method))
            return $"{method!.ContainingType.ToDisplayString()}.{method.Name}";

        // A narrowly constrained fallback keeps legacy projects useful when the referenced
        // UniDBClient assembly is unavailable. It requires both the known method and an
        // explicitly declared UniDBClient receiver plus the known namespace import.
        if (invocation.Expression is not MemberAccessExpressionSyntax { Expression: var receiver, Name.Identifier.ValueText: var name } ||
            !UniDbMethods.Contains(name)) return null;
        var receiverSymbol = model.GetSymbolInfo(receiver).Symbol;
        var declarationType = receiverSymbol switch
        {
            ILocalSymbol local => local.DeclaringSyntaxReferences.FirstOrDefault()?.GetSyntax()
                .AncestorsAndSelf().OfType<VariableDeclarationSyntax>().FirstOrDefault()?.Type,
            IFieldSymbol field => field.DeclaringSyntaxReferences.FirstOrDefault()?.GetSyntax()
                .AncestorsAndSelf().OfType<FieldDeclarationSyntax>().FirstOrDefault()?.Declaration.Type,
            IParameterSymbol parameter => parameter.DeclaringSyntaxReferences.FirstOrDefault()?.GetSyntax() is ParameterSyntax p ? p.Type : null,
            _ => null
        };
        if (declarationType is null) return null;
        var typeText = declarationType.ToString();
        var fullyQualified = typeText is "CheckOne.ClientLib.UniDBClient" or "global::CheckOne.ClientLib.UniDBClient";
        var imported = typeText == "UniDBClient" && invocation.SyntaxTree.GetRoot()
            .DescendantNodes().OfType<UsingDirectiveSyntax>()
            .Any(u => u.Name?.ToString() == "CheckOne.ClientLib");
        return fullyQualified || imported ? $"CheckOne.ClientLib.UniDBClient.{name}" : null;
    }

    private static IEnumerable<MetadataReference> DefaultReferences()
    {
        var assemblies = new[] { typeof(object).Assembly, typeof(Enumerable).Assembly };
        return assemblies.Select(a => MetadataReference.CreateFromFile(a.Location)).DistinctBy(r => r.Display);
    }
}
