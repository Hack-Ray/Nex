using System.Collections.Concurrent;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace Nex.CSharp;

/// <summary>How nex finds a member again, also from another project.</summary>
/// <param name="Name">
/// The ID of XML documentation without its prefix, for example `Shop.Orders.Save(System.Int32)`.
/// It is the same in code and in a library, and has the types of all parameters.
/// </param>
/// <param name="Source">Null when only the name of the package tells where it is.</param>
/// <param name="Problem">Why it cannot be told which member is meant.</param>
internal sealed record Member(string Kind, string? Package, string? Source, string Name, string? Problem = null);

internal sealed class Members(Solution solution)
{
    private readonly ConcurrentDictionary<ISymbol, bool> _active = new(SymbolEqualityComparer.Default);

    /// <summary>The declaration itself: not a construction of it, nor an accessor.</summary>
    public static ISymbol Canonical(ISymbol symbol)
    {
        if (symbol is IMethodSymbol method)
        {
            method = method.ReducedFrom ?? method;
            if (method.AssociatedSymbol is IPropertySymbol or IEventSymbol)
                return method.AssociatedSymbol.OriginalDefinition;
            return method.OriginalDefinition;
        }
        return symbol.OriginalDefinition;
    }

    public static string? Kind(ISymbol symbol) => symbol switch
    {
        IMethodSymbol { MethodKind: MethodKind.Constructor or MethodKind.StaticConstructor } => "constructor",
        IMethodSymbol
        {
            MethodKind: MethodKind.Ordinary or MethodKind.ExplicitInterfaceImplementation or MethodKind.Destructor
                or MethodKind.UserDefinedOperator or MethodKind.Conversion or MethodKind.DeclareMethod,
        } => "method",
        IPropertySymbol => "property",
        IEventSymbol => "event",
        IFieldSymbol => "field",
        _ => null,
    };

    public static string? Name(ISymbol symbol) => symbol.GetDocumentationCommentId() is { Length: > 2 } id ? id[2..] : null;

    public static bool IsPlatform(IAssemblySymbol? assembly) =>
        assembly is null || Platform.IsProvider(assembly) || (assembly is not ISourceAssemblySymbol && Platform.IsFramework(assembly.Name));

    /// <summary>
    /// Whether a declaration is worth an object: it has code that can call something, or it
    /// can lead to such code. Plain data such as `{ get; set; }` is left out.
    /// </summary>
    public bool IsListed(ISymbol symbol)
    {
        var fromCode = symbol.ContainingAssembly is ISourceAssemblySymbol;
        switch (symbol)
        {
            case IMethodSymbol { MethodKind: MethodKind.Constructor, IsImplicitlyDeclared: true } constructor:
                return constructor is { IsStatic: false, Parameters.Length: 0, ContainingType.TypeKind: TypeKind.Class };
            case IMethodSymbol method:
                return Kind(method) is not null && !method.IsImplicitlyDeclared;
            case IPropertySymbol property when fromCode:
                return !property.IsImplicitlyDeclared && property.DeclaringSyntaxReferences.Any(r => HasCode(r.GetSyntax())) || IsActive(property);
            case IPropertySymbol property:
                return !IsGenerated(property.GetMethod ?? property.SetMethod);
            case IEventSymbol @event when fromCode:
                return @event.DeclaringSyntaxReferences.Any(r => r.GetSyntax() is EventDeclarationSyntax);
            case IEventSymbol @event:
                return !IsGenerated(@event.AddMethod);
            case IFieldSymbol field:
                return fromCode && IsActive(field);
            default:
                return false;
        }
    }

    private static bool IsGenerated(IMethodSymbol? accessor) => accessor is null || accessor.GetAttributes()
        .Any(a => a.AttributeClass?.Name == "CompilerGeneratedAttribute");

    private static bool HasCode(SyntaxNode node) => node switch
    {
        IndexerDeclarationSyntax => true,
        PropertyDeclarationSyntax property => property.ExpressionBody is not null
            || property.Parent is InterfaceDeclarationSyntax
            || property.Modifiers.Any(m => m.IsKind(SyntaxKind.AbstractKeyword) || m.IsKind(SyntaxKind.ExternKeyword))
            || property.AccessorList!.Accessors.Any(a => a.Body is not null || a.ExpressionBody is not null),
        _ => false,
    };

    /// <summary>Whether the initial value of a field or property runs code of the sources.</summary>
    public bool IsActive(ISymbol symbol) => _active.GetOrAdd(symbol, s =>
    {
        foreach (var reference in s.DeclaringSyntaxReferences)
        {
            var value = Initializer(reference.GetSyntax());
            if (value is null || value is LiteralExpressionSyntax)
                continue;
            var model = solution.Model(reference.SyntaxTree);
            if (model.GetConstantValue(value).HasValue)
                continue;
            foreach (var node in value.DescendantNodesAndSelf().OfType<ExpressionSyntax>())
            {
                if (node is not (InvocationExpressionSyntax or BaseObjectCreationExpressionSyntax or SimpleNameSyntax))
                    continue;
                // `nameof(...)` is a call only by its looks.
                if (node is not SimpleNameSyntax && model.GetConstantValue(node).HasValue)
                    continue;
                var info = model.GetSymbolInfo(node);
                if (info.Symbol is null ? node is not SimpleNameSyntax
                    : info.Symbol is IMethodSymbol or IPropertySymbol
                        && (Platform.IsProvider(info.Symbol.ContainingAssembly) || !IsPlatform(info.Symbol.ContainingAssembly)))
                    return true;
            }
        }
        return false;
    });

    public static ExpressionSyntax? Initializer(SyntaxNode declaration) => declaration switch
    {
        VariableDeclaratorSyntax { Parent.Parent: FieldDeclarationSyntax } variable => variable.Initializer?.Value,
        PropertyDeclarationSyntax property => property.Initializer?.Value,
        _ => null,
    };

    /// <summary>Where a member of the sources is, or null when it is of no interest.</summary>
    /// <param name="user">The project whose code mentions it.</param>
    public Member? Find(ISymbol symbol, Unit user)
    {
        symbol = Canonical(symbol);
        if (Kind(symbol) is not { } kind || IsPlatform(symbol.ContainingAssembly) || !IsListed(symbol) || Name(symbol) is not { } name)
            return null;
        var assembly = symbol.ContainingAssembly;
        if (solution.Of(assembly, user) is { } unit && user.Confirmed.Contains(unit))
            return new Member(kind, unit.Package, unit.Source, name);

        // Only the name of the assembly connects the project with the one that builds it.
        var builders = solution.Builders(assembly.Name);
        switch (builders)
        {
            case []:
                return IsFromPackage(user, assembly)
                    ? null
                    : new Member(kind, assembly.Name, null, name);
            case [var only]:
                var original = assembly is ISourceAssemblySymbol ? symbol : Same(symbol, only);
                if (original is not null)
                {
                    if (!IsListed(original))
                        return null;
                    name = Name(original) ?? name;
                }
                return new Member(kind, only.Package, only.Source, name);
            default:
                // nex reports several sources itself. It knows nothing about two projects of
                // one source with the same name.
                var isOne = builders.GroupBy(b => b.Source).All(g => g.Count() == 1);
                return isOne
                    ? new Member(kind, builders[0].Package, null, name)
                    : new Member(kind, null, null, name, $"{name} in {assembly.Name} may be from {Solution.Names(builders)}");
        }
    }

    private static bool IsFromPackage(Unit user, IAssemblySymbol assembly) =>
        user.Compilation.GetMetadataReference(assembly) is PortableExecutableReference { FilePath: { } path }
        && Link.IsPackagePath(Paths.Normalize(path));

    /// <summary>
    /// The member in code that a member of a library was built from. The types of parameters
    /// can come from packages that are not here; the code then only has their short names.
    /// </summary>
    private static ISymbol? Same(ISymbol symbol, Unit builder)
    {
        var type = builder.Compilation.Assembly.GetTypeByMetadataName(MetadataName(symbol.ContainingType));
        if (type is null)
            return null;
        var candidates = type.GetMembers(symbol.Name)
            .Where(m => Kind(m) == Kind(symbol) && Arity(m) == Arity(symbol) && Parameters(m).Length == Parameters(symbol).Length)
            .ToList();
        var exact = candidates.Where(m => Name(m) == Name(symbol)).ToList();
        if (exact.Count == 0)
        {
            exact = candidates.Where(m => Parameters(m).Zip(Parameters(symbol))
                .All(p => p.First.RefKind == RefKind.None == (p.Second.RefKind == RefKind.None) && Similar(p.First.Type, p.Second.Type))).ToList();
        }
        return exact is [var one] ? one : null;
    }

    private static int Arity(ISymbol symbol) => symbol is IMethodSymbol method ? method.Arity : 0;

    private static System.Collections.Immutable.ImmutableArray<IParameterSymbol> Parameters(ISymbol symbol) => symbol switch
    {
        IMethodSymbol method => method.Parameters,
        IPropertySymbol property => property.Parameters,
        _ => [],
    };

    private static bool Similar(ITypeSymbol a, ITypeSymbol b)
    {
        switch (a, b)
        {
            case (IArrayTypeSymbol x, IArrayTypeSymbol y):
                return x.Rank == y.Rank && Similar(x.ElementType, y.ElementType);
            case (IPointerTypeSymbol x, IPointerTypeSymbol y):
                return Similar(x.PointedAtType, y.PointedAtType);
            case (ITypeParameterSymbol x, ITypeParameterSymbol y):
                return x.Ordinal == y.Ordinal && x.TypeParameterKind == y.TypeParameterKind;
            case (INamedTypeSymbol x, INamedTypeSymbol y):
                var isUnknown = x.TypeKind == TypeKind.Error || y.TypeKind == TypeKind.Error;
                return x.Name == y.Name && x.TypeArguments.Length == y.TypeArguments.Length
                    && (isUnknown || Name(x.OriginalDefinition) == Name(y.OriginalDefinition))
                    && x.TypeArguments.Zip(y.TypeArguments).All(p => Similar(p.First, p.Second));
            default:
                return a.TypeKind == TypeKind.Dynamic || b.TypeKind == TypeKind.Dynamic;
        }
    }

    private static string MetadataName(INamedTypeSymbol type)
    {
        if (type.ContainingType is { } outer)
            return $"{MetadataName(outer)}+{type.MetadataName}";
        return type.ContainingNamespace is { IsGlobalNamespace: false } name ? $"{name.ToDisplayString()}.{type.MetadataName}" : type.MetadataName;
    }
}
