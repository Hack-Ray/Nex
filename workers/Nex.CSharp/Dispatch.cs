using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Nex.Worker;

namespace Nex.CSharp;

/// <summary>
/// A call of an interface or virtual member can run any member that implements or overrides
/// it. Which one is not known, so these relations have a name of their own.
/// </summary>
internal sealed class Dispatch(Solution solution, Results results)
{
    private const string MayCall = "MAY_CALL";

    public void Run()
    {
        foreach (var unit in solution.Units)
        {
            var types = new List<INamedTypeSymbol>();
            results.Try(Solution.Owner(unit), () => types.AddRange(Types(unit.Compilation.Assembly.GlobalNamespace)));
            foreach (var type in types)
            {
                var file = type.DeclaringSyntaxReferences is [var first, ..] ? solution.File(first.SyntaxTree) : null;
                results.Try(file ?? Solution.Owner(unit), () => Analyze(unit, type));
            }
        }
    }

    private static IEnumerable<INamedTypeSymbol> Types(INamespaceOrTypeSymbol container)
    {
        foreach (var member in container.GetMembers())
        {
            if (member is INamedTypeSymbol type)
                yield return type;
            if (member is INamespaceOrTypeSymbol inner)
            {
                foreach (var nested in Types(inner))
                    yield return nested;
            }
        }
    }

    private void Analyze(Unit unit, INamedTypeSymbol type)
    {
        foreach (var member in type.GetMembers())
        {
            var overridden = member switch
            {
                IMethodSymbol method => method.OverriddenMethod,
                IPropertySymbol property => property.OverriddenProperty,
                IEventSymbol @event => @event.OverriddenEvent,
                _ => (ISymbol?)null,
            };
            Connect(unit, overridden, member);
        }
        if (type.TypeKind == TypeKind.Interface)
            return;
        foreach (var member in type.AllInterfaces.Where(i => !Members.IsPlatform(i.ContainingAssembly)).SelectMany(i => i.GetMembers()))
        {
            if (type.FindImplementationForInterfaceMember(member) is { } implementation
                && !SymbolEqualityComparer.Default.Equals(implementation.OriginalDefinition, member.OriginalDefinition))
                Connect(unit, member, implementation);
        }
    }

    private void Connect(Unit unit, ISymbol? caller, ISymbol implementation)
    {
        implementation = Members.Canonical(implementation);
        if (caller is null || !solution.Members.IsListed(implementation)
            || solution.Of(implementation.ContainingAssembly, unit) is not { } home
            || Members.Name(implementation) is not { } name)
            return;
        var found = solution.Members.Find(caller, unit);
        if (found is null)
            return;
        foreach (var reference in implementation.DeclaringSyntaxReferences)
        {
            // The relation belongs to the file that has the implementation.
            if (solution.File(reference.SyntaxTree) is not { } file
                || results[file].Find(Members.Kind(implementation)!, home.Package, name) is not { } definition)
                continue;
            var line = file.LineAt(Identifier(reference.GetSyntax()));
            if (found.Problem is { } problem)
                results[file].Report(definition, "ambiguous", problem, line);
            else
                results[file].Refer(new Reference(false, definition, MayCall, [found.Kind], null, [], found.Name, line)
                {
                    Package = found.Package,
                    Source = found.Source,
                    Incoming = true,
                });
        }
    }

    private static int Identifier(SyntaxNode node) => node switch
    {
        MethodDeclarationSyntax method => method.Identifier.SpanStart,
        PropertyDeclarationSyntax property => property.Identifier.SpanStart,
        IndexerDeclarationSyntax indexer => indexer.ThisKeyword.SpanStart,
        EventDeclarationSyntax @event => @event.Identifier.SpanStart,
        _ => node.SpanStart,
    };
}
