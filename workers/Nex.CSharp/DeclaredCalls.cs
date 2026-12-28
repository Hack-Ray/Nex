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
    /// <param name="hasRival">Whether the call becomes a gap anyway.</param>
    public bool IsDeclared(InvocationExpressionSyntax node, IMethodSymbol? method, SymbolInfo info, bool hasRival, int? owner, int line)
    {
        if (solution.SqlCalls.Count == 0 || (method?.Name ?? NameOf(node.Expression)) is not { } name)
            return false;
        // With arguments of unknown types several forms can be meant.
        var methods = method is not null ? [method] : info.CandidateSymbols.OfType<IMethodSymbol>().ToList();
        var found = solution.SqlCalls.Where(c => c.Methods.Contains(name))
            .Select(c => (IsOf: IsOf(c.Type, node, name), c.SqlArgument)).ToList();
        var positions = found.Where(f => f.IsOf == true).Select(f => f.SqlArgument).Distinct().ToList();
        if (positions.Count == 0)
        {
            // Without the missing base the compiler takes one that is here. It is no gap then.
            if (method is null || !found.Exists(f => f.IsOf is null))
                return false;
            if (!hasRival)
                result.Report(owner, "unresolved_call", $"nothing shows which {name} is meant; a base class is missing", line);
            return true;
        }
        // The declared method comes before an extension method that is only named alike.
        methods.RemoveAll(m => m.ReducedFrom is not null && !solution.SqlCalls.Any(c => c.Methods.Contains(name) && IsNamed(m.ContainingType, c.Type)));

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
            // A parameter for text gets one, even if the value is converted. A text for a
            // parameter of another type belongs to a form that is not here.
            var isText = types.Append(given).Any(t => t?.SpecialType == SpecialType.System_String);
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

    /// <summary>
    /// Knows the declared types even if their library is missing. It only counts where the
    /// usual model has no answer, since a missing library may not be there for a project at all.
    /// </summary>
    private readonly Lazy<SemanticModel> _declared = new(() => solution.DeclaredModel(model.SyntaxTree));

    /// <returns>Null when a missing base may have the method, but a class here has one of that name too.</returns>
    private bool? IsOf(string declared, InvocationExpressionSyntax node, string name)
    {
        var receiver = Receiver(node.Expression);
        var isKnown = model.GetSymbolInfo(node).Symbol is not null
            || (receiver is not null && model.GetTypeInfo(receiver).Type is { } usual && IsKnown(NotNull(usual)));
        var types = isKnown ? model : _declared.Value;
        // What a method without a receiver belongs to: this class, or one around it.
        IEnumerable<ITypeSymbol> Around()
        {
            for (var type = types.GetEnclosingSymbol(node.SpanStart)?.ContainingType; type is not null; type = type.ContainingType)
                yield return type;
        }
        var users = receiver is null ? Around() : types.GetTypeInfo(receiver).Type is { } found ? [NotNull(found)] : [];
        var info = types.GetSymbolInfo(node);
        // With arguments of unknown types several forms can be meant.
        var methods = info.Symbol is IMethodSymbol only ? [only] : info.CandidateSymbols.OfType<IMethodSymbol>().ToList();
        if (methods.Exists(m => m.MethodKind == MethodKind.LocalFunction))
            return false;
        // `ICommand.Execute()` says nothing about a call with arguments.
        var count = node.ArgumentList.Arguments.Count;
        if (methods.Exists(m => CodeWalker.Takes(m, count)))
            methods.RemoveAll(m => !CodeWalker.Takes(m, count));
        // The closest class that has the method hides those around it.
        foreach (var user in users)
        {
            var isHere = methods.Exists(m => m.ReducedFrom is null && Bases(user).Any(t => SymbolEqualityComparer.Default.Equals(t.OriginalDefinition, m.ContainingType.OriginalDefinition)));
            // A method of a derived class that fits comes before those of its bases.
            if (isHere && info.Symbol is IMethodSymbol chosen && !OverridesMissing(chosen))
                return IsOf(declared, chosen, [user]);
            if (HasMissingBase(user) && Inherits(user, declared))
            {
                return MethodsOf(user, name).All(m => IsOf(declared, m, [user])) ? true : null;
            }
            if (isHere)
            {
                users = [user];
                break;
            }
        }
        if (methods.Count > 0)
            return methods.TrueForAll(m => IsOf(declared, m, users));
        if (receiver is not null && users.Any(t => Inherits(t, declared)))
            return true;
        if (receiver is null)
        {
            return UsingsAt(node).Any(u => u.StaticKeyword != default
                && (Resolve(u.NamespaceOrType, model.Compilation.GetSemanticModel(u.SyntaxTree), types.Compilation.GetSemanticModel(u.SyntaxTree)) is { } type ? IsNamed(type, declared) : NameOf(u.NamespaceOrType) == declared));
        }
        // The name of a missing class. A declaration with a namespace has no missing one.
        return types.GetSymbolInfo(receiver).Symbol is null or IErrorTypeSymbol
            && (types.GetAliasInfo(receiver)?.Target.Name ?? (IsName(receiver) ? NameOf(receiver) : null)) == declared;
    }

    /// <summary>Whether the method that is overridden first, below any number of others, is not here.</summary>
    private static bool OverridesMissing(IMethodSymbol method)
    {
        var first = method;
        while (first.OverriddenMethod is { } overridden)
            first = overridden;
        return first.IsOverride;
    }

    /// <summary>The first type of a base list counts as a class. Others are interfaces, which give a class no methods.</summary>
    private static bool HasMissingBase(ITypeSymbol type) => WithInterfaces(type)
        .Any(t => t.TypeKind == TypeKind.Error || t.ContainingAssembly?.Name.StartsWith(Solution.DeclaredAssembly, StringComparison.Ordinal) == true);

    private static IEnumerable<IMethodSymbol> MethodsOf(ITypeSymbol type, string name) => WithInterfaces(type)
        .SelectMany(t => t.GetMembers()).OfType<IMethodSymbol>()
        .Where(m => m.Name == name || (m.MethodKind == MethodKind.ExplicitInterfaceImplementation && m.Name.EndsWith("." + name, StringComparison.Ordinal)));

    private static IEnumerable<ITypeSymbol> WithInterfaces(ITypeSymbol type) =>
        type.TypeKind is TypeKind.Interface or TypeKind.TypeParameter ? Bases(type).Concat(type.AllInterfaces) : Bases(type);

    /// <summary>A type parameter can also be what is left of a call whose types are missing.</summary>
    private static bool IsKnown(ITypeSymbol type) => type.TypeKind is not (TypeKind.Error or TypeKind.TypeParameter);

    /// <summary>The first model that knows a type decides. Both are for the file with the name.</summary>
    private static ITypeSymbol? Resolve(TypeSyntax name, SemanticModel usual, SemanticModel declared) =>
        usual.GetSymbolInfo(name).Symbol is ITypeSymbol known && IsKnown(NotNull(known)) ? NotNull(known)
            : (declared.GetSymbolInfo(name).Symbol as ITypeSymbol ?? declared.GetTypeInfo(name).Type) is { } type ? NotNull(type) : null;

    private bool IsOf(string declared, IMethodSymbol method, IEnumerable<ITypeSymbol> users)
    {
        if (method.MethodKind == MethodKind.LocalFunction)
            return false;
        for (var one = (method.ReducedFrom ?? method).OriginalDefinition; one is not null; one = one.OverriddenMethod?.OriginalDefinition)
        {
            var type = one.ContainingType;
            // It overrides a method of a base that is missing.
            if (OverridesMissing(one) && Inherits(type, declared))
                return true;
            // The method can also implement one of a declared interface.
            if (IsNamed(type, declared) || type.AllInterfaces.Any(i => IsNamed(i, declared) && i.GetMembers(one.Name)
                    .Any(m => SymbolEqualityComparer.Default.Equals(type.FindImplementationForInterfaceMember(m)?.OriginalDefinition, one))))
                return true;
        }
        // A class can also inherit the method: `OrderHelper.RunSql` of `OrderHelper : DbHelper`.
        var owner = method.ContainingType.OriginalDefinition;
        return method.ReducedFrom is null && users.Any(user => Bases(user).Any(t => SymbolEqualityComparer.Default.Equals(t.OriginalDefinition, owner))
            && Bases(user).TakeWhile(t => !SymbolEqualityComparer.Default.Equals(t.OriginalDefinition, owner))
                // The one before it can also be another constraint.
                .Any(t => IsNamed(t, declared) && Bases(t).Concat(t.AllInterfaces).Any(b => SymbolEqualityComparer.Default.Equals(b.OriginalDefinition, owner))));
    }

    public bool IsDeclaredName(string name) => solution.SqlCalls.Any(c => c.Methods.Contains(name));

    /// <summary>
    /// Whether a type that is not here stands beside the one with the method, as in
    /// `where T : IKnown, IMissing`, and can have the method that is meant.
    /// </summary>
    public bool HasMissingRival(InvocationExpressionSyntax node, IMethodSymbol method)
    {
        // Without a receiver, only an interface can get methods from several types.
        var user = Receiver(node.Expression) is { } receiver ? model.GetTypeInfo(receiver).Type
            : model.GetEnclosingSymbol(node.SpanStart)?.ContainingType is { TypeKind: TypeKind.Interface } around ? around : null;
        if (method.ReducedFrom is not null || user is null)
            return false;
        var seen = new HashSet<ISymbol>(SymbolEqualityComparer.Default) { method.ContainingType.OriginalDefinition };
        var open = new Stack<ITypeSymbol>([user]);
        while (open.TryPop(out var one))
        {
            one = NotNull(one);
            if (one.TypeKind == TypeKind.Error)
                return true;
            // What the type with the method inherits itself is hidden by it.
            if (!seen.Add(one.OriginalDefinition))
                continue;
            if (one is ITypeParameterSymbol written && HasMissingConstraint(written))
                return true;
            IEnumerable<ITypeSymbol?> parents = one is ITypeParameterSymbol parameter ? parameter.ConstraintTypes
                : one.TypeKind == TypeKind.Interface ? one.Interfaces : new[] { one.BaseType };
            foreach (var parent in parents.OfType<ITypeSymbol>())
                open.Push(parent);
        }
        return false;
    }

    /// <summary>
    /// The compiler drops a constraint like `IMissing?`, so this looks at what is written. A
    /// method that overrides or implements another one does not repeat the constraints.
    /// </summary>
    private bool HasMissingConstraint(ITypeParameterSymbol parameter)
    {
        var open = new Stack<ITypeParameterSymbol>([parameter]);
        while (open.TryPop(out var one))
        {
            if (one.DeclaringSyntaxReferences.SelectMany(r => Parents(r.GetSyntax()))
                    .Any(t => solution.Model(t.SyntaxTree).GetTypeInfo(t).Type is { } type && NotNull(type).TypeKind == TypeKind.Error))
                return true;
            if (one.DeclaringMethod is not { } method)
                continue;
            foreach (var other in method.ExplicitInterfaceImplementations.Append(method.OverriddenMethod).OfType<IMethodSymbol>())
                open.Push(other.OriginalDefinition.TypeParameters[one.Ordinal]);
        }
        return false;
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
            var written = one.DeclaringSyntaxReferences.Where(r => solution.File(r.SyntaxTree) is not null)
                .SelectMany(r => Parents(r.GetSyntax())).ToList();
            var parents = written.Select(t => Resolve(t, solution.Model(t.SyntaxTree), solution.DeclaredModel(t.SyntaxTree)));
            // An overriding method does not repeat the constraints.
            if (written.Count == 0)
            {
                parents = one is not ITypeParameterSymbol parameter ? one.Interfaces.Append(one.BaseType)
                    : parameter.DeclaringMethod?.OverriddenMethod is { } overridden ? [overridden.OriginalDefinition.TypeParameters[parameter.Ordinal]]
                    : parameter.ConstraintTypes;
            }
            foreach (var parent in parents)
            {
                if (parent is not null)
                    open.Push(parent);
            }
        }
        return false;
    }

    private static IEnumerable<TypeSyntax> Parents(SyntaxNode declaration) => declaration switch
    {
        TypeDeclarationSyntax type => type.BaseList?.Types.Select(t => t.Type) ?? [],
        TypeParameterSyntax parameter => (parameter.Parent?.Parent switch
        {
            TypeDeclarationSyntax type => type.ConstraintClauses,
            DelegateDeclarationSyntax type => type.ConstraintClauses,
            MethodDeclarationSyntax method => method.ConstraintClauses,
            LocalFunctionStatementSyntax local => local.ConstraintClauses,
            _ => default,
        }).Where(c => c.Name.Identifier.ValueText == parameter.Identifier.ValueText)
            .SelectMany(c => c.Constraints).OfType<TypeConstraintSyntax>().Select(c => c.Type)
            // `notnull` and `unmanaged` look like types.
            .Where(t => !t.IsNotNull && !t.IsUnmanaged),
        _ => [],
    };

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
