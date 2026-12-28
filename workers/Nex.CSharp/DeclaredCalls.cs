using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace Nex.CSharp;

/// <summary>Methods that the settings declare to run SQL, with `[[sql_calls]]`.</summary>
internal sealed partial class Commands
{
    /// <summary>
    /// Whether the settings explain the SQL of a call. The call itself is still a relation
    /// when the sources have the method.
    /// </summary>
    public bool IsDeclared(InvocationExpressionSyntax node, IMethodSymbol? method, SymbolInfo info, int? owner, int line)
    {
        if (solution.SqlCalls.Count == 0 || (method?.Name ?? NameOf(node.Expression)) is not { } name)
            return false;
        // With arguments of unknown types several forms can be meant.
        var methods = method is not null ? [method] : info.CandidateSymbols.OfType<IMethodSymbol>().ToList();
        var positions = solution.SqlCalls.Where(c => c.Methods.Contains(name) && IsOf(c.Type, node))
            .Select(c => c.SqlArgument).Distinct().ToList();
        if (positions.Count == 0)
            return false;

        var isExplained = false;
        foreach (var position in positions)
        {
            var forms = methods.Select(m => ParameterAt(m, position)).ToList();
            if (forms.Count > 0 && forms.TrueForAll(p => p is null))
                continue;
            if (ArgumentAt(node, methods, forms, position) is not { } text)
            {
                result.Report(owner, "dynamic_sql", $"nothing shows the text that {name} gets", line);
                isExplained = true;
                continue;
            }
            var types = forms.OfType<IParameterSymbol>().Select(TypeOfOne).ToList();
            var given = model.GetTypeInfo(text).Type;
            // The text of a command is found where the command gets it.
            var isCommand = types.Exists(IsCommand) || IsCommand(given);
            // A parameter for text gets one, even if the value is converted.
            var isText = types.Exists(t => t?.SpecialType == SpecialType.System_String);
            if (!isCommand && !isText && (types.Exists(IsNoText) || (given is not null && IsNoText(NotNull(given)))))
                continue;
            isExplained = true;
            if (!isCommand)
                Run(text, new Holder(node, ""), node, SqlServer, name, owner);
        }
        // Another form of the method, or a wrong position in the settings.
        if (!isExplained && node.ArgumentList.Arguments.Any(a => IsString(a.Expression) || IsUnknown(a.Expression)
            || model.GetTypeInfo(a.Expression).ConvertedType?.TypeKind == TypeKind.Delegate))
        {
            result.Report(owner, "unsupported_database_call", $"{name} is declared to run SQL, but the declared argument is no text here", line);
            isExplained = true;
        }
        return isExplained;
    }

    /// <summary>The settings do not tell the database. Without a declaration it is this one too.</summary>
    private const string SqlServer = "sqlserver";

    // ---- Arguments -----------------------------------------------------------------------

    /// <summary>Counted like in the declaration, so `this` of an extension method is the first one.</summary>
    private static IParameterSymbol? ParameterAt(IMethodSymbol method, int position)
    {
        var all = (method.ReducedFrom ?? method).Parameters;
        return position < all.Length ? all[position] : all is [.., { IsParams: true } rest] ? rest : null;
    }

    private static ITypeSymbol? TypeOfOne(IParameterSymbol parameter) =>
        parameter is { IsParams: true, Type: IArrayTypeSymbol list } ? list.ElementType : parameter.Type;

    /// <returns>Null when the call leaves it out, or when nothing tells which one it is.</returns>
    private static ExpressionSyntax? ArgumentAt(InvocationExpressionSyntax node, List<IMethodSymbol> methods, List<IParameterSymbol?> forms, int position)
    {
        if (methods.Exists(m => m.ReducedFrom is not null))
        {
            if (position == 0)
                return Receiver(node.Expression);
            position--;
        }
        var arguments = node.ArgumentList.Arguments;
        if (forms.OfType<IParameterSymbol>().Select(p => p.Name).Distinct().ToList() is [var name]
            && arguments.FirstOrDefault(a => a.NameColon?.Name.Identifier.ValueText == name) is { } named)
            return named.Expression;
        // An argument without a name is always in its place, also behind one with a name.
        return position < arguments.Count && arguments[position].NameColon is null ? arguments[position].Expression : null;
    }

    /// <summary>For example the connection that another form of the method gets first.</summary>
    private static bool IsNoText(ITypeSymbol? type) => type is not null
        && (Is(type, "Connection") || Is(type, "Transaction") || type.TypeKind == TypeKind.Delegate
            || (type.IsValueType && !type.Name.EndsWith("InterpolatedStringHandler", StringComparison.Ordinal)));

    // ---- Types ---------------------------------------------------------------------------

    /// <summary>Knows the declared types even if their library is missing. Only for <see cref="IsOf(string, InvocationExpressionSyntax)"/>.</summary>
    private readonly Lazy<SemanticModel> _declared = new(() => solution.DeclaredModel(model.SyntaxTree));

    private bool IsOf(string declared, InvocationExpressionSyntax node)
    {
        var types = _declared.Value;
        var receiver = Receiver(node.Expression);
        // What a method without a receiver belongs to: this class, or one around it.
        IEnumerable<ITypeSymbol> Around()
        {
            for (var type = types.GetEnclosingSymbol(node.SpanStart)?.ContainingType; type is not null; type = type.ContainingType)
                yield return type;
        }
        var users = receiver is null ? Around() : types.GetTypeInfo(receiver).Type is { } known ? [NotNull(known)] : [];
        var isUser = users.Any(t => Inherits(t, declared));
        var info = types.GetSymbolInfo(node);
        // With arguments of unknown types several forms can be meant.
        var methods = info.Symbol is IMethodSymbol one ? [one] : info.CandidateSymbols.OfType<IMethodSymbol>().ToList();
        // The methods of a missing type are unknown, but come before extension methods.
        if (methods.Count > 0 && !(isUser && methods.TrueForAll(m => m.ReducedFrom is not null)))
            return methods.TrueForAll(m => IsOf(declared, m, users));
        if (isUser)
            return true;
        if (receiver is null)
        {
            return UsingsAt(node).Any(u => u.StaticKeyword != default
                && (types.GetSymbolInfo(u.NamespaceOrType).Symbol is ITypeSymbol type ? IsNamed(type, declared) : NameOf(u.NamespaceOrType) == declared));
        }
        // The name of a missing class. A declaration with a namespace has no missing one.
        return types.GetSymbolInfo(receiver).Symbol is null or IErrorTypeSymbol
            && (types.GetAliasInfo(receiver)?.Target.Name ?? (IsName(receiver) ? NameOf(receiver) : null)) == declared;
    }

    private static bool IsOf(string declared, IMethodSymbol method, IEnumerable<ITypeSymbol> users)
    {
        if (method.MethodKind == MethodKind.LocalFunction)
            return false;
        for (var one = (method.ReducedFrom ?? method).OriginalDefinition; one is not null; one = one.OverriddenMethod?.OriginalDefinition)
        {
            var type = one.ContainingType;
            // The method can also implement one of a declared interface.
            if (IsNamed(type, declared) || type.AllInterfaces.Any(i => IsNamed(i, declared) && i.GetMembers(one.Name)
                    .Any(m => SymbolEqualityComparer.Default.Equals(type.FindImplementationForInterfaceMember(m)?.OriginalDefinition, one))))
                return true;
        }
        // A class can also inherit the method: `OrderHelper.RunSql` of `OrderHelper : DbHelper`.
        var owner = method.ContainingType.OriginalDefinition;
        return method.ReducedFrom is null && users.Any(user => Bases(user).Any(t => SymbolEqualityComparer.Default.Equals(t.OriginalDefinition, owner))
            && Bases(user).TakeWhile(t => !SymbolEqualityComparer.Default.Equals(t.OriginalDefinition, owner)).Any(t => IsNamed(t, declared)));
    }

    /// <summary>
    /// Whether a type is the declared one, derives from it or implements it. The list of bases
    /// counts as it is written, since nothing tells whether a missing type is an interface.
    /// </summary>
    private bool Inherits(ITypeSymbol type, string declared)
    {
        var seen = new HashSet<ISymbol>(SymbolEqualityComparer.Default);
        var open = new Stack<ITypeSymbol>([type]);
        while (open.TryPop(out var one))
        {
            if (!seen.Add(one.OriginalDefinition))
                continue;
            if (IsNamed(one, declared))
                return true;
            var written = one.DeclaringSyntaxReferences.Where(r => solution.File(r.SyntaxTree) is not null).Select(r => r.GetSyntax()).OfType<TypeDeclarationSyntax>()
                .SelectMany(t => t.BaseList?.Types.Select(b => solution.DeclaredModel(b.SyntaxTree).GetTypeInfo(b.Type).Type) ?? []);
            foreach (var parent in written.Append(one.BaseType).Concat(one.Interfaces).Concat((one as ITypeParameterSymbol)?.ConstraintTypes ?? []))
            {
                if (parent is not null)
                    open.Push(parent);
            }
        }
        return false;
    }

    private static IEnumerable<ITypeSymbol> Bases(ITypeSymbol type)
    {
        for (var one = type; one is not null; one = one.BaseType)
            yield return one;
        if (type is ITypeParameterSymbol parameter)
        {
            foreach (var one in parameter.ConstraintTypes.SelectMany(Bases))
                yield return one;
        }
    }

    /// <summary>A type that is not here may be a class, but `DbHelper?` is then a `Nullable`.</summary>
    private static ITypeSymbol NotNull(ITypeSymbol type) =>
        type is INamedTypeSymbol { OriginalDefinition.SpecialType: SpecialType.System_Nullable_T, TypeArguments: [var inner] } ? inner : type;

    private static bool IsNamed(ITypeSymbol type, string declared) => type.Name.Length > 0
        && (declared.Contains('.') ? type.OriginalDefinition.ToDisplayString(WholeName) == declared : type.Name == declared);

    private static readonly SymbolDisplayFormat WholeName = new(typeQualificationStyle: SymbolDisplayTypeQualificationStyle.NameAndContainingTypesAndNamespaces);

    /// <summary>`DbHelper`, `Data.DbHelper` or `global::Data.DbHelper`, but no value.</summary>
    private bool IsName(ExpressionSyntax expression) => expression switch
    {
        MemberAccessExpressionSyntax access => IsName(access.Expression),
        AliasQualifiedNameSyntax => true,
        SimpleNameSyntax => model.GetSymbolInfo(expression).Symbol is null or INamespaceOrTypeSymbol,
        _ => false,
    };

    private static string? NameOf(TypeSyntax name) => name switch
    {
        QualifiedNameSyntax all => all.Right.Identifier.ValueText,
        AliasQualifiedNameSyntax all => all.Name.Identifier.ValueText,
        SimpleNameSyntax one => one.Identifier.ValueText,
        _ => null,
    };

    /// <summary>The directives that count at a place. Those of another block of the same namespace do not.</summary>
    private IEnumerable<UsingDirectiveSyntax> UsingsAt(SyntaxNode place) => place.Ancestors().SelectMany(n => n switch
    {
        BaseNamespaceDeclarationSyntax space => space.Usings,
        CompilationUnitSyntax unit => unit.Usings,
        _ => default,
    }).Concat(_shared.Value);

    private readonly Lazy<List<UsingDirectiveSyntax>> _shared = new(() => model.Compilation.SyntaxTrees
        .SelectMany(t => t.GetCompilationUnitRoot().Usings).Where(u => u.GlobalKeyword != default).ToList());
}
