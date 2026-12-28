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
            var argumentType = model.GetTypeInfo(text);
            var types = forms.OfType<IParameterSymbol>().Select(TypeOfOne).ToList();
            // A value type can supply the SQL through an implicit conversion to string.
            if (argumentType.ConvertedType?.SpecialType != SpecialType.System_String)
                types.Add(argumentType.Type);
            // The text of a command is found where the command gets it.
            var isCommand = types.Exists(IsCommand);
            if (!isCommand && types.Exists(IsNoText))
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
            || (type.IsValueType && NotNull(type).TypeKind != TypeKind.Error && !type.Name.EndsWith("InterpolatedStringHandler", StringComparison.Ordinal)));

    // ---- Types ---------------------------------------------------------------------------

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
            return methods.TrueForAll(m => IsOf(declared, m, users, node));
        var receiverAt = receiver is null ? node : model.GetSymbolInfo(receiver).Symbol?.DeclaringSyntaxReferences
            .FirstOrDefault()?.GetSyntax() ?? receiver;
        if (users.Any(user => IsNamedInHierarchy(user, declared, receiverAt)))
            return true;
        return receiver is null
            ? ScopeUsings(node).Any(u => u.Alias is null && u.StaticKeyword != default
                && IsWritten(u.NamespaceOrType.ToString(), declared, u))
            : IsUnknownName(receiver) && IsWritten(WithoutAlias(receiver), declared, receiver);
    }

    private bool IsOf(string declared, IMethodSymbol method, IEnumerable<ITypeSymbol> users, SyntaxNode at)
    {
        if (method.MethodKind == MethodKind.LocalFunction)
            return false;
        for (var one = method.ReducedFrom ?? method; one is not null; one = one.OverriddenMethod)
        {
            if (IsNamed(one.ContainingType, declared, at))
                return true;
        }
        // Or implement it for a declared interface.
        if (method.ContainingType.AllInterfaces.Any(i => IsNamed(i, declared, at)
            && i.GetMembers(method.Name).Any(m => SymbolEqualityComparer.Default.Equals(method.ContainingType.FindImplementationForInterfaceMember(m), method.OriginalDefinition))))
            return true;
        // A class can also inherit the method: `OrderHelper.RunSql` of `OrderHelper : DbHelper`.
        var owner = method.ContainingType.OriginalDefinition;
        return method.ReducedFrom is null && users.Any(user => Bases(user).Any(t => SymbolEqualityComparer.Default.Equals(t.OriginalDefinition, owner))
            && Bases(user).TakeWhile(t => !SymbolEqualityComparer.Default.Equals(t.OriginalDefinition, owner)).Any(t => IsNamed(t, declared, at)));
    }

    private bool IsNamedInHierarchy(ITypeSymbol type, string declared, SyntaxNode at)
    {
        var derived = type;
        foreach (var one in Bases(type))
        {
            var baseSites = one.TypeKind == TypeKind.Error && !SymbolEqualityComparer.Default.Equals(one, type)
                ? derived.DeclaringSyntaxReferences.Select(r => r.GetSyntax()).OfType<TypeDeclarationSyntax>()
                    .SelectMany(d => d.BaseList?.Types ?? default)
                    .Where(b => SymbolEqualityComparer.Default.Equals(
                        model.Compilation.GetSemanticModel(b.SyntaxTree).GetTypeInfo(b.Type).Type, one))
                    .Select(b => (SyntaxNode)b.Type).ToList()
                : [];
            if (baseSites.Count == 0 ? IsNamed(one, declared, at) : baseSites.Any(site => IsNamed(one, declared, site)))
                return true;
            derived = one;
        }
        return type.AllInterfaces.Any(i => IsNamed(i, declared, at));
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

    private bool IsNamed(ITypeSymbol type, string declared, SyntaxNode at)
    {
        if (type.Name.Length == 0)
            return false;
        var name = Qualifier(type) is { } prefix ? $"{prefix}.{type.Name}" : type.Name;
        return type.TypeKind == TypeKind.Error ? IsWritten(name, declared, at)
            : declared.Contains('.') ? WithoutArguments(name) == declared : type.Name == declared;
    }

    /// <summary>Whether a name in the code can mean the declared type, which is not here.</summary>
    private bool IsWritten(string written, string declared, SyntaxNode at)
    {
        written = WithoutArguments(written);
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
        return (!written.Contains('.') && ScopeUsings(at).Any(u => u.Alias is null && u.StaticKeyword == default
                && u.NamespaceOrType.ToString().Replace("global::", "") == space))
            || at.Ancestors().OfType<BaseNamespaceDeclarationSyntax>()
                .Any(n => model.Compilation.GetSemanticModel(n.SyntaxTree).GetDeclaredSymbol(n)?.ToDisplayString() is { } around
                    && (around == space || around.StartsWith(space + ".", StringComparison.Ordinal)));
    }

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

    /// <summary>A name such as `Data.DbHelper` that starts with nothing that has a value.</summary>
    private bool IsUnknownName(ExpressionSyntax expression) =>
        model.GetSymbolInfo(expression).Symbol switch
        {
            ITypeSymbol { TypeKind: not TypeKind.Error } => false,
            not (null or INamespaceOrTypeSymbol) => false,
            _ => expression switch
            {
                MemberAccessExpressionSyntax access => IsUnknownName(access.Expression),
                AliasQualifiedNameSyntax or SimpleNameSyntax => true,
                _ => false,
            },
        };

    /// <summary>`D.DbHelper` after `using D = Shop.Data` is `Shop.Data.DbHelper`.</summary>
    private string WithoutAlias(ExpressionSyntax receiver)
    {
        var written = receiver.ToString();
        var end = written.IndexOfAny(['.', ':', '<', ' ', '\r', '\n']);
        var first = end < 0 ? written : written[..end];
        // The closest one counts. One above all namespaces has the whole name.
        var own = receiver.Ancestors().Select(n => n switch
        {
            BaseNamespaceDeclarationSyntax space => (space.Usings, Start: ""),
            CompilationUnitSyntax file => (file.Usings, Start: "global::"),
            _ => default,
        }).SelectMany(u => u.Usings.Select(one => (Using: one, u.Start)));
        var shared = _globalUsings.Value.Select(one => (Using: one, Start: "global::"));
        var (found, start) = own.Concat(shared).FirstOrDefault(u => u.Using.Alias?.Name.Identifier.ValueText == first);
        return found is null ? written : start + found.NamespaceOrType.ToString().Replace("global::", "") + written[first.Length..].Replace("::", ".");
    }

    private IEnumerable<UsingDirectiveSyntax> ScopeUsings(SyntaxNode at) =>
        at.Ancestors().SelectMany(n => n switch
        {
            BaseNamespaceDeclarationSyntax space => space.Usings,
            CompilationUnitSyntax file => file.Usings,
            _ => default,
        }).Concat(_globalUsings.Value);

    private readonly Lazy<List<UsingDirectiveSyntax>> _globalUsings = new(() =>
        model.Compilation.SyntaxTrees.SelectMany(t => t.GetCompilationUnitRoot().Usings)
            .Where(u => u.GlobalKeyword != default).ToList());
}
