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
        var positions = solution.SqlCalls.Where(c => c.Methods.Contains(name) && IsOf(c.Type, node, methods))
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

    /// <summary>For `var`, and for types that contain or inherit each other in code with errors.</summary>
    private const int MaxSteps = 20;

    private bool IsOf(string declared, InvocationExpressionSyntax node, List<IMethodSymbol> methods)
    {
        var receiver = Receiver(node.Expression);
        // What a method without a receiver belongs to: this class, or one around it.
        IEnumerable<ITypeSymbol> Around()
        {
            for (var type = model.GetEnclosingSymbol(node.SpanStart)?.ContainingType; type is not null; type = type.ContainingType)
                yield return type;
        }
        var users = receiver is null ? Around() : model.GetTypeInfo(receiver).Type is { } known ? [NotNull(known)] : [];
        if (methods.Count > 0)
            return methods.TrueForAll(m => IsOf(declared, m, users));
        if (receiver is null)
            return users.Any(t => Inherits(t, declared)) || UsingsAt(node).Any(u => u.StaticKeyword != default && IsMeant(u.NamespaceOrType, declared));
        if (IsUnknownName(receiver))
            return IsMeant(receiver, declared);
        return users.Any(t => t.TypeKind == TypeKind.Error ? IsMissing(t, Origin(receiver, t, 0), declared) : Inherits(t, declared));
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

    /// <summary>
    /// Whether a type is the declared one or derives from it. Where a base is missing, its
    /// name counts as it is written in the list of bases, maybe in another file.
    /// </summary>
    private bool Inherits(ITypeSymbol type, string declared)
    {
        var known = new HashSet<ISymbol>(SymbolEqualityComparer.Default);
        var next = new Stack<ITypeSymbol>([type]);
        while (next.TryPop(out var one))
        {
            if (!known.Add(one.OriginalDefinition))
                continue;
            if (IsNamed(one, declared))
                return true;
            foreach (var written in one.DeclaringSyntaxReferences.SelectMany(r => Parents(r.GetSyntax())))
            {
                if (ModelOf(written)?.GetTypeInfo(written).Type is not { } parent)
                    continue;
                if (parent.TypeKind != TypeKind.Error)
                    next.Push(parent);
                else if (IsMeant(written, declared))
                    return true;
            }
            if (one.DeclaringSyntaxReferences.IsEmpty && one.BaseType is { } inherited)
                next.Push(inherited);
        }
        return false;
    }

    private static IEnumerable<TypeSyntax> Parents(SyntaxNode declaration) => declaration switch
    {
        BaseTypeDeclarationSyntax type => type.BaseList?.Types.Select(t => t.Type) ?? [],
        TypeParameterSyntax parameter => (parameter.Parent?.Parent switch
        {
            TypeDeclarationSyntax type => type.ConstraintClauses,
            MethodDeclarationSyntax method => method.ConstraintClauses,
            LocalFunctionStatementSyntax local => local.ConstraintClauses,
            _ => default,
        }).Where(c => c.Name.Identifier.ValueText == parameter.Identifier.ValueText)
            .SelectMany(c => c.Constraints).OfType<TypeConstraintSyntax>().Select(c => c.Type),
        _ => [],
    };

    /// <summary>A type that is not here may be a class, but `DbHelper?` is then a `Nullable`.</summary>
    private static ITypeSymbol NotNull(ITypeSymbol type) =>
        type is INamedTypeSymbol { OriginalDefinition.SpecialType: SpecialType.System_Nullable_T, TypeArguments: [var inner] } ? inner : type;

    /// <summary>For a type whose whole name is known.</summary>
    private static bool IsNamed(ITypeSymbol type, string declared) => type.Name.Length > 0
        && (declared.Contains('.') ? WithoutArguments(Qualifier(type) is { } prefix ? $"{prefix}.{type.Name}" : type.Name) == declared : type.Name == declared);

    // ---- Names of missing types ----------------------------------------------------------

    /// <summary>Without the place where it is written, only the whole name or a short declaration counts.</summary>
    private bool IsMissing(ITypeSymbol type, TypeSyntax? written, string declared) =>
        written is not null ? IsMeant(written, declared) : IsNamed(type, declared);

    /// <summary>Where the code names the missing type that a value has.</summary>
    private TypeSyntax? Origin(ExpressionSyntax value, ITypeSymbol type, int steps)
    {
        if (steps > MaxSteps || ModelOf(value) is not { } own)
            return null;
        TypeSyntax? In(SyntaxNode? around) => around is null || ModelOf(around) is not { } context ? null
            : around.DescendantNodesAndSelf().OfType<TypeSyntax>().FirstOrDefault(t => !t.IsVar && (t == around || SyntaxFacts.IsInTypeOnlyContext(t))
                && context.GetTypeInfo(t).Type is { TypeKind: TypeKind.Error } one && one.Name == type.Name);
        // `new DbHelper()`, `(DbHelper)value` and `Get<DbHelper>()`.
        if (In(value) is { } here && SyntaxFacts.IsInTypeOnlyContext(here))
            return here;
        foreach (var part in value.DescendantNodesAndSelf().OfType<ExpressionSyntax>())
        {
            foreach (var reference in own.GetSymbolInfo(part).Symbol?.DeclaringSyntaxReferences ?? [])
            {
                var (named, source) = reference.GetSyntax() switch
                {
                    VariableDeclaratorSyntax { Parent: VariableDeclarationSyntax all } one => (all.Type, one.Initializer?.Value),
                    PropertyDeclarationSyntax one => (one.Type, null),
                    IndexerDeclarationSyntax one => (one.Type, null),
                    MethodDeclarationSyntax one => (one.ReturnType, null),
                    LocalFunctionStatementSyntax one => (one.ReturnType, null),
                    ForEachStatementSyntax one => (one.Type, one.Expression),
                    // The type of a parameter of a lambda comes from the call that gets the lambda.
                    ParameterSyntax one => (one.Type, one.Ancestors().OfType<InvocationExpressionSyntax>().FirstOrDefault()?.Expression),
                    SingleVariableDesignationSyntax { Parent: DeclarationExpressionSyntax one } => (one.Type, one.Ancestors().OfType<InvocationExpressionSyntax>().FirstOrDefault()?.Expression),
                    SingleVariableDesignationSyntax { Parent: DeclarationPatternSyntax one } => (one.Type, null),
                    // `var (helper, count) = Make()`, also in `foreach`.
                    SingleVariableDesignationSyntax one => (null, one.Ancestors().Select(n => n switch
                    {
                        AssignmentExpressionSyntax all => all.Right,
                        ForEachVariableStatementSyntax all => all.Expression,
                        _ => null,
                    }).FirstOrDefault(e => e is not null)),
                    FromClauseSyntax one => (one.Type, one.Expression),
                    LetClauseSyntax one => (null, one.Expression),
                    JoinClauseSyntax one => (one.Type, one.InExpression),
                    _ => ((TypeSyntax?)null, (ExpressionSyntax?)null),
                };
                // `Make(out var helper)` and `Use(helper => ...)` get it from a parameter.
                if ((In(named) ?? In((reference.GetSyntax() as MethodDeclarationSyntax)?.ParameterList)) is { } found)
                    return found;
                if (named is null or { IsVar: true } && source is not null && Origin(source, type, steps + 1) is { } earlier)
                    return earlier;
            }
        }
        return null;
    }

    /// <summary>Whether a name can mean the declared type, with what `using` makes available there.</summary>
    private bool IsMeant(ExpressionSyntax name, string declared)
    {
        var written = WithoutArguments(WithoutAlias(name));
        var isWhole = written.StartsWith("global::", StringComparison.Ordinal);
        if (isWhole)
            written = written["global::".Length..];
        if (!declared.Contains('.'))
            return written[(written.LastIndexOf('.') + 1)..] == declared;
        if (written == declared)
            return true;
        if (isWhole || !declared.EndsWith("." + written, StringComparison.Ordinal))
            return false;
        var space = declared[..^(written.Length + 1)];
        // A namespace import exposes its types, but not its child namespace names.
        return (!written.Contains('.') && UsingsAt(name).Any(u => u.Alias is null && u.StaticKeyword == default && WithoutGlobal(u.NamespaceOrType) == space))
            || name.Ancestors().OfType<BaseNamespaceDeclarationSyntax>().Any(n => ModelOf(n)?.GetDeclaredSymbol(n)?.ToDisplayString() is { } around
                && (around == space || around.StartsWith(space + ".", StringComparison.Ordinal)));
    }

    /// <summary>`D.DbHelper` after `using D = Shop.Data` is `Shop.Data.DbHelper`.</summary>
    private string WithoutAlias(ExpressionSyntax name)
    {
        var written = name.ToString();
        var end = written.IndexOfAny(['.', ':', '<', ' ', '\r', '\n']);
        var first = end < 0 ? written : written[..end];
        if (UsingsAt(name).FirstOrDefault(u => u.Alias?.Name.Identifier.ValueText == first) is not { } alias)
            return written;
        // One above all namespaces has the whole name.
        return (alias.Parent is CompilationUnitSyntax ? "global::" : "") + WithoutGlobal(alias.NamespaceOrType) + written[first.Length..].Replace("::", ".");
    }

    private static string WithoutGlobal(TypeSyntax name) => name.ToString().Replace("global::", "");

    /// <summary>`Shop.Repository&lt;int&gt;` becomes `Shop.Repository`.</summary>
    private static string WithoutArguments(string name)
    {
        var depth = 0;
        return string.Concat(name.Where(c =>
        {
            depth += c == '<' ? 1 : 0;
            var isPart = depth == 0 && !char.IsWhiteSpace(c);
            depth -= c == '>' ? 1 : 0;
            return isPart;
        }));
    }

    /// <summary>A name such as `Data.DbHelper` of a type that is not here. It stands for no value.</summary>
    private bool IsUnknownName(ExpressionSyntax expression) => expression switch
    {
        _ when model.GetSymbolInfo(expression).Symbol is not (null or INamespaceSymbol or IErrorTypeSymbol) => false,
        MemberAccessExpressionSyntax access => IsUnknownName(access.Expression),
        AliasQualifiedNameSyntax or SimpleNameSyntax => true,
        _ => false,
    };

    /// <summary>
    /// The directives that count at a place, the closest ones first. Those of another file or
    /// of another block of the same namespace do not, unless they are global.
    /// </summary>
    private IEnumerable<UsingDirectiveSyntax> UsingsAt(SyntaxNode place)
    {
        var own = place.Ancestors().SelectMany(n => n switch
        {
            BaseNamespaceDeclarationSyntax space => space.Usings,
            CompilationUnitSyntax unit => unit.Usings,
            _ => default,
        });
        return ModelOf(place)?.Compilation is { } compilation ? own.Concat(SharedBy(compilation)) : own;
    }

    private readonly Dictionary<Compilation, List<UsingDirectiveSyntax>> _shared = [];

    private List<UsingDirectiveSyntax> SharedBy(Compilation compilation)
    {
        if (!_shared.TryGetValue(compilation, out var shared))
        {
            _shared[compilation] = shared = compilation.SyntaxTrees
                .SelectMany(t => t.GetCompilationUnitRoot().Usings.Where(u => u.GlobalKeyword != default)).ToList();
        }
        return shared;
    }

    private SemanticModel? ModelOf(SyntaxNode node) =>
        node.SyntaxTree == model.SyntaxTree ? model : solution.File(node.SyntaxTree) is null ? null : solution.Model(node.SyntaxTree);
}
