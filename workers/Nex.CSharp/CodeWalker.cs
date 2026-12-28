using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Nex.Worker;

namespace Nex.CSharp;

/// <summary>
/// Finds the members that a file defines and what their code uses. Lambdas and local
/// functions belong to the member around them, top-level statements to the file.
/// </summary>
internal sealed class CodeWalker : CSharpSyntaxWalker
{
    private const string Calls = "CALLS";

    /// <summary>The code only mentions the member, for example to call it later.</summary>
    private const string Uses = "USES";

    private const int ShownNames = 3;

    private readonly Solution _solution;
    private readonly Unit _unit;
    private readonly SourceFile _file;
    private readonly FileResult _result;
    private readonly SyntaxTree _tree;
    private readonly SemanticModel _model;
    private readonly Commands _commands;

    /// <summary>Names that are already reported as a call.</summary>
    private readonly HashSet<SyntaxNode> _handled = [];
    private readonly List<(int? Owner, string Name, int Line)> _unresolved = [];
    private readonly bool _isIncomplete;
    private readonly HashSet<SyntaxNode> _covered = [];
    private int? _owner;

    public CodeWalker(Solution solution, Unit unit, SourceFile file, FileResult result)
    {
        _solution = solution;
        _unit = unit;
        _file = file;
        _result = result;
        _tree = unit.Trees[file];
        _model = unit.Compilation.GetSemanticModel(_tree);
        _commands = new Commands(solution, file, result, _model);
        _isIncomplete = unit.IsIncomplete || Solution.HasUnknownUsing(unit, _model);
    }

    public void Run()
    {
        Visit(_tree.GetRoot());
        _result.Surround(Hash(_tree.GetRoot().DescendantTokens(n => !_covered.Contains(n))));
        foreach (var calls in _unresolved.GroupBy(u => u.Owner))
        {
            var names = calls.Select(c => c.Name).Distinct().ToList();
            var more = names.Count > ShownNames ? $" and {names.Count - ShownNames} more" : "";
            _result.Report(calls.Key, "unresolved_call",
                $"nothing shows what {string.Join(", ", names.Take(ShownNames))}{more} mean{(names.Count == 1 ? "s" : "")}",
                calls.Min(c => c.Line));
        }
    }

    /// <summary>Of code without comments, white space and marks for editors.</summary>
    private static string Hash(IEnumerable<SyntaxToken> code)
    {
        using var hash = new Tokens();
        foreach (var token in code)
        {
            foreach (var trivia in token.LeadingTrivia)
            {
                // Code that is turned off here is compiled somewhere else.
                if (trivia.IsKind(SyntaxKind.DisabledTextTrivia)
                    || (trivia.IsDirective && trivia.Kind() is not (SyntaxKind.RegionDirectiveTrivia or SyntaxKind.EndRegionDirectiveTrivia)))
                    hash.Add(trivia.ToString().Trim());
            }
            if (token.Text.Length > 0)
                hash.Add(token.Text);
        }
        return hash.Finish();
    }

    private int Line(SyntaxNode node) => _file.LineAt(node.SpanStart);

    private int Line(SyntaxToken token) => _file.LineAt(token.SpanStart);

    // ---- Definitions ---------------------------------------------------------------------

    /// <summary>Attributes run no code of the member.</summary>
    public override void VisitAttributeList(AttributeListSyntax node) { }

    public override void VisitClassDeclaration(ClassDeclarationSyntax node) => VisitType(node);
    public override void VisitStructDeclaration(StructDeclarationSyntax node) => VisitType(node);
    public override void VisitRecordDeclaration(RecordDeclarationSyntax node) => VisitType(node);
    public override void VisitInterfaceDeclaration(InterfaceDeclarationSyntax node) => VisitType(node);
    public override void VisitEnumDeclaration(EnumDeclarationSyntax node) { }
    public override void VisitDelegateDeclaration(DelegateDeclarationSyntax node) { }

    private void VisitType(TypeDeclarationSyntax node)
    {
        var type = _model.GetDeclaredSymbol(node)!;
        var saved = _owner;
        var constructor = node.ParameterList is null
            ? type.InstanceConstructors.FirstOrDefault(c => c.IsImplicitlyDeclared && _solution.Members.IsListed(c))
            : type.InstanceConstructors.FirstOrDefault(c => c.DeclaringSyntaxReferences.Any(r => r.GetSyntax() == node));
        if (constructor is not null && Define(constructor, Line(node.Identifier), null))
        {
            // Every part of the type defines it, so that no part depends on another file.
            var calls = node.BaseList?.Types.OfType<PrimaryConstructorBaseTypeSyntax>().FirstOrDefault();
            if (calls is not null)
            {
                Refer(_model.GetSymbolInfo(calls).Symbol, Line(calls));
                Visit(calls.ArgumentList);
            }
            else if (node.BaseList is not null)
            {
                CallBase(type, Line(node.Identifier));
            }
            UseInitializers(type, Line(node.Identifier), node);
        }
        _owner = null;
        foreach (var member in node.Members)
            Visit(member);
        _owner = saved;
    }

    public override void VisitConstructorDeclaration(ConstructorDeclarationSyntax node) => Member(node, node.Identifier, () =>
    {
        if (_model.GetDeclaredSymbol(node) is { IsStatic: false } constructor
            && !(node.Initializer?.ThisOrBaseKeyword.IsKind(SyntaxKind.ThisKeyword) ?? false))
        {
            if (node.Initializer is null)
                CallBase(constructor.ContainingType, Line(node.Identifier));
            UseInitializers(constructor.ContainingType, Line(node.Identifier), null);
        }
    });

    public override void VisitMethodDeclaration(MethodDeclarationSyntax node) => Member(node, node.Identifier);
    public override void VisitDestructorDeclaration(DestructorDeclarationSyntax node) => Member(node, node.Identifier);
    public override void VisitOperatorDeclaration(OperatorDeclarationSyntax node) => Member(node, node.OperatorToken);
    public override void VisitConversionOperatorDeclaration(ConversionOperatorDeclarationSyntax node) => Member(node, node.OperatorKeyword);
    public override void VisitPropertyDeclaration(PropertyDeclarationSyntax node) => Member(node, node.Identifier);
    public override void VisitIndexerDeclaration(IndexerDeclarationSyntax node) => Member(node, node.ThisKeyword);
    public override void VisitEventDeclaration(EventDeclarationSyntax node) => Member(node, node.Identifier);

    private void Member(MemberDeclarationSyntax node, SyntaxToken name, Action? before = null)
    {
        var saved = _owner;
        if (_model.GetDeclaredSymbol(node) is { } symbol && _solution.Members.IsListed(symbol) && Define(symbol, Line(name), node))
        {
            before?.Invoke();
            DefaultVisit(node);
        }
        _owner = saved;
    }

    public override void VisitFieldDeclaration(FieldDeclarationSyntax node)
    {
        foreach (var variable in node.Declaration.Variables)
        {
            if (variable.Initializer is null || _model.GetDeclaredSymbol(variable) is not IFieldSymbol field || !_solution.Members.IsListed(field))
                continue;
            var saved = _owner;
            if (Define(field, Line(variable.Identifier), variable))
                Visit(variable.Initializer);
            _owner = saved;
        }
    }

    /// <param name="code">Null for a constructor that only the head of its type declares.</param>
    private bool Define(ISymbol symbol, int line, SyntaxNode? code)
    {
        if (Members.Name(symbol) is not { } name)
            return false;
        var definition = _result.Define(Members.Kind(symbol)!, _unit.Package, name, line);
        _result.Contains(definition, Hash(code?.DescendantTokens() ?? []));
        if (code is not null)
            _covered.Add(code);
        _owner = definition;
        return true;
    }

    /// <summary>A constructor without `: base(...)` calls the one without arguments.</summary>
    private void CallBase(INamedTypeSymbol type, int line)
    {
        var constructors = type.BaseType?.InstanceConstructors ?? [];
        Refer(constructors.FirstOrDefault(c => c.Parameters.Length == 0)
            ?? constructors.FirstOrDefault(c => c.Parameters.All(p => p.IsOptional || p.IsParams)), line);
    }

    /// <summary>A constructor also runs the initial values of fields and properties.</summary>
    private void UseInitializers(INamedTypeSymbol type, int line, SyntaxNode? part)
    {
        foreach (var member in type.GetMembers().Where(m => m is IFieldSymbol or IPropertySymbol && !m.IsStatic && !m.IsImplicitlyDeclared))
        {
            var isHere = part is null || member.DeclaringSyntaxReferences.Any(r => r.SyntaxTree == _tree && part.Span.Contains(r.Span));
            if (isHere && _solution.Members.IsActive(member))
                Refer(member, line, Uses);
        }
    }

    // ---- Uses ----------------------------------------------------------------------------

    private void Refer(ISymbol? symbol, int line, string kind = Calls)
    {
        if (symbol is null || _solution.Members.Find(symbol, _unit) is not { } member)
            return;
        if (member.Problem is { } problem)
        {
            _result.Report(_owner, "ambiguous", problem, line);
            return;
        }
        _result.Refer(new Reference(false, _owner, kind, [member.Kind], null, [], member.Name, line)
        {
            Package = member.Package,
            Source = member.Source,
        });
    }

    private bool CanBeScanned(string name, string? type) =>
        (type == name || _solution.MethodNames.Contains(name)) && (type is null || _solution.TypeNames.Contains(type));

    private bool Unresolved(string name, string? type, int line)
    {
        // Packages explain most unknown names. Only what the sources also define can be meant.
        var isGap = _isIncomplete || CanBeScanned(name, type);
        if (isGap)
            _unresolved.Add((_owner, type is null || type == name ? name : $"{type}.{name}", line));
        return isGap;
    }

    public override void Visit(SyntaxNode? node)
    {
        switch (node)
        {
            case ExpressionSyntax { Parent: ArgumentSyntax or EqualsValueClauseSyntax or ReturnStatementSyntax
                or ArrowExpressionClauseSyntax or AssignmentExpressionSyntax or IfStatementSyntax or WhileStatementSyntax
                or DoStatementSyntax or ForStatementSyntax or ConditionalExpressionSyntax or PrefixUnaryExpressionSyntax
                or BinaryExpressionSyntax { RawKind: (int)SyntaxKind.LogicalAndExpression or (int)SyntaxKind.LogicalOrExpression } } expression:
                if (_model.GetConversion(expression) is { IsUserDefined: true, MethodSymbol: { } conversion })
                    Refer(conversion, Line(node));
                break;
            case QueryClauseSyntax clause:
                var info = _model.GetQueryClauseInfo(clause);
                Refer(info.CastInfo.Symbol, Line(node));
                Refer(info.OperationInfo.Symbol, Line(node));
                break;
            case AwaitExpressionSyntax wait:
                var awaited = _model.GetAwaitExpressionInfo(wait);
                foreach (var part in new ISymbol?[] { awaited.GetAwaiterMethod, awaited.IsCompletedProperty, awaited.GetResultMethod })
                    Refer(part, Line(node));
                break;
            case SelectOrGroupClauseSyntax or OrderingSyntax:
                Refer(_model.GetSymbolInfo(node).Symbol, Line(node));
                break;
        }
        base.Visit(node);
    }

    public override void VisitInvocationExpression(InvocationExpressionSyntax node)
    {
        if (node.Expression is IdentifierNameSyntax { Identifier.ValueText: "nameof" } && _model.GetConstantValue(node).HasValue)
            return;
        var name = node.Expression switch
        {
            MemberAccessExpressionSyntax access => access.Name,
            MemberBindingExpressionSyntax binding => binding.Name,
            SimpleNameSyntax simple => simple,
            _ => null,
        };
        var info = _model.GetSymbolInfo(node);
        var line = name is null ? Line(node) : Line(name.Identifier);
        var method = info.Symbol as IMethodSymbol ?? Single(info, node.ArgumentList);
        if (method is null || method.MethodKind is not (MethodKind.DelegateInvoke or MethodKind.FunctionPointerSignature))
        {
            if (name is not null)
                _handled.Add(name);
            Called(node, method, info, name?.Identifier.ValueText, line);
        }
        Visit(node.Expression);
        Visit(node.ArgumentList);
    }

    private void Called(InvocationExpressionSyntax node, IMethodSymbol? method, SymbolInfo info, string? name, int line)
    {
        // A call of .NET is no relation, but one that is declared would be lost.
        var hasRival = method is not null && (_solution.Members.Find(method, _unit) is not null || _commands.IsDeclaredName(method.Name))
            && _commands.HasMissingRival(node, method);
        var isDeclared = _commands.IsDeclared(node, method, info, hasRival, _owner, line);
        var type = UnknownReceiver(node.Expression);
        if (!isDeclared && (_commands.IsUnknownCall(node, method, info, _owner, line)
                || _commands.GetsSql(node, method, info, name is not null && CanBeScanned(name, type), _owner, line)))
            return;
        if (method is not null)
        {
            if (hasRival)
                _result.Report(_owner, "unresolved_call", $"nothing shows which {name} is meant; a constraint or base interface is missing", line);
            else
                Refer(method, line);
        }
        else if (info.CandidateReason == CandidateReason.OverloadResolutionFailure
            && info.CandidateSymbols.Length > 1 && info.CandidateSymbols.Any(s => _solution.Members.Find(s, _unit) is not null))
        {
            _result.Report(_owner, "ambiguous", $"{name} has {info.CandidateSymbols.Length} forms; some types are unknown here", line);
        }
        else if (name is not null && !Unresolved(name, type, line) && !isDeclared)
        {
            _commands.IsUnknownCall(node, method, info, _owner, line, isLast: true);
        }
    }

    /// <summary>The name of the type in front of a call, if it has one that is unknown.</summary>
    private string? UnknownReceiver(ExpressionSyntax called)
    {
        if (called is not MemberAccessExpressionSyntax { Expression: { } receiver })
            return null;
        if (_model.GetTypeInfo(receiver).Type is { TypeKind: TypeKind.Error, Name: { Length: > 0 } known } && known != "var")
            return known;
        return receiver is SimpleNameSyntax or MemberAccessExpressionSyntax && _model.GetSymbolInfo(receiver) is { Symbol: null, CandidateSymbols.Length: 0 }
            && _model.GetTypeInfo(receiver).Type is null or { TypeKind: TypeKind.Error }
            && receiver is SimpleNameSyntax simple && char.IsUpper(simple.Identifier.ValueText[0])
                ? simple.Identifier.ValueText
                : null;
    }

    /// <summary>
    /// The only method that a call can mean although an argument has an unknown type. The
    /// program compiles somewhere, so the types fit when nothing else can.
    /// </summary>
    private IMethodSymbol? Single(SymbolInfo info, BaseArgumentListSyntax? arguments)
    {
        if (info.CandidateSymbols is [IMethodSymbol only] && info.CandidateReason is CandidateReason.Inaccessible or CandidateReason.LateBound)
            return info.CandidateSymbols[0] as IMethodSymbol;
        if (info.CandidateReason != CandidateReason.OverloadResolutionFailure)
            return null;
        var count = arguments?.Arguments.Count ?? 0;
        var fitting = info.CandidateSymbols.OfType<IMethodSymbol>().Where(m => Takes(m, count)).ToList();
        if (fitting is not [var one])
            return null;
        var isUnknown = one.Parameters.Any(p => HasUnknown(p.Type))
            || (arguments?.Arguments.Any(a => IsUnknown(a.Expression)) ?? false);
        // A longer base type may have another method of that name.
        for (var type = one.ContainingType.BaseType; type is not null; type = type.BaseType)
        {
            if (type.TypeKind == TypeKind.Error)
                return null;
        }
        return isUnknown ? one : null;
    }

    /// <summary>Whether a call of the method can have that many arguments.</summary>
    public static bool Takes(IMethodSymbol method, int count) => (count <= method.Parameters.Length || method.Parameters.Any(p => p.IsParams))
        && count >= method.Parameters.Count(p => !p.IsOptional && !p.IsParams);

    private bool IsUnknown(ExpressionSyntax expression) => expression is AnonymousFunctionExpressionSyntax
        ? expression.DescendantNodes().OfType<ExpressionSyntax>().Any(e => e is not AnonymousFunctionExpressionSyntax && IsUnknown(e))
        : _model.GetTypeInfo(expression).Type is { } type ? HasUnknown(type) : _model.GetSymbolInfo(expression).Symbol is null && expression is not LiteralExpressionSyntax;

    private static bool HasUnknown(ITypeSymbol type) => type switch
    {
        { TypeKind: TypeKind.Error } => true,
        IArrayTypeSymbol array => HasUnknown(array.ElementType),
        INamedTypeSymbol named => named.TypeArguments.Any(HasUnknown),
        _ => false,
    };

    public override void VisitObjectCreationExpression(ObjectCreationExpressionSyntax node) => Created(node);
    public override void VisitImplicitObjectCreationExpression(ImplicitObjectCreationExpressionSyntax node) => Created(node);

    private void Created(BaseObjectCreationExpressionSyntax node)
    {
        var info = _model.GetSymbolInfo(node);
        var type = _model.GetTypeInfo(node).Type;
        if (info.Symbol is IMethodSymbol constructor || (constructor = Single(info, node.ArgumentList)!) is not null)
            Refer(constructor, Line(node));
        else if (type is { TypeKind: TypeKind.Error, Name: { Length: > 0 } name } && !_commands.IsUnknownCommand(node, name, _owner))
            Unresolved(name, name, Line(node));
        else if (info.CandidateSymbols.Any(s => _solution.Members.Find(s, _unit) is not null))
            _result.Report(_owner, "ambiguous", $"{type?.Name} has {info.CandidateSymbols.Length} constructors; some types are unknown here", Line(node));
        _commands.Created(node, type, _owner);
        DefaultVisit(node);
    }

    public override void VisitConstructorInitializer(ConstructorInitializerSyntax node)
    {
        var info = _model.GetSymbolInfo(node);
        if ((info.Symbol as IMethodSymbol ?? Single(info, node.ArgumentList)) is { } constructor)
            Refer(constructor, Line(node));
        else if (info.CandidateSymbols.Any(s => _solution.Members.Find(s, _unit) is not null))
            _result.Report(_owner, "ambiguous", $"the constructor has {info.CandidateSymbols.Length} forms; some types are unknown here", Line(node));
        Visit(node.ArgumentList);
    }

    public override void VisitIdentifierName(IdentifierNameSyntax node) => Mentioned(node);

    public override void VisitGenericName(GenericNameSyntax node)
    {
        Mentioned(node);
        DefaultVisit(node);
    }

    private void Mentioned(SimpleNameSyntax node)
    {
        if (_handled.Contains(node))
            return;
        var info = _model.GetSymbolInfo(node);
        var symbol = info.Symbol ?? (info.CandidateSymbols is [IMethodSymbol or IPropertySymbol] ? info.CandidateSymbols[0] : null);
        switch (symbol)
        {
            case IMethodSymbol or IFieldSymbol:
                Refer(symbol, Line(node), Uses);
                break;
            case IPropertySymbol or IEventSymbol:
                Refer(symbol, Line(node));
                break;
            case null when info.CandidateSymbols.OfType<IMethodSymbol>().Any(m => _solution.Members.Find(m, _unit) is not null):
                _result.Report(_owner, "ambiguous", $"{node.Identifier.ValueText} has {info.CandidateSymbols.Length} forms", Line(node));
                break;
        }
    }

    public override void VisitAssignmentExpression(AssignmentExpressionSyntax node)
    {
        if (!node.IsKind(SyntaxKind.SimpleAssignmentExpression))
            Refer(_model.GetSymbolInfo(node).Symbol, Line(node));
        else if (node.Left is TupleExpressionSyntax or DeclarationExpressionSyntax)
            Refer(_model.GetDeconstructionInfo(node).Method, Line(node));
        _commands.Assigned(node, _owner);
        DefaultVisit(node);
    }

    public override void VisitElementAccessExpression(ElementAccessExpressionSyntax node) => Operator(node);
    public override void VisitElementBindingExpression(ElementBindingExpressionSyntax node) => Operator(node);
    public override void VisitImplicitElementAccess(ImplicitElementAccessSyntax node) => Operator(node);
    public override void VisitBinaryExpression(BinaryExpressionSyntax node) => Operator(node);
    public override void VisitPrefixUnaryExpression(PrefixUnaryExpressionSyntax node) => Operator(node);
    public override void VisitPostfixUnaryExpression(PostfixUnaryExpressionSyntax node) => Operator(node);
    public override void VisitCastExpression(CastExpressionSyntax node) => Operator(node);

    private void Operator(ExpressionSyntax node)
    {
        var info = _model.GetSymbolInfo(node);
        if ((info.Symbol ?? (info.CandidateSymbols is [var only] ? only : null)) is (IMethodSymbol or IPropertySymbol) and var symbol)
            Refer(symbol, Line(node));
        DefaultVisit(node);
    }

    public override void VisitInitializerExpression(InitializerExpressionSyntax node)
    {
        if (node.IsKind(SyntaxKind.CollectionInitializerExpression))
        {
            foreach (var element in node.Expressions)
                Refer(_model.GetCollectionInitializerSymbolInfo(element).Symbol, Line(element));
        }
        DefaultVisit(node);
    }

    public override void VisitForEachStatement(ForEachStatementSyntax node) => Loop(node);
    public override void VisitForEachVariableStatement(ForEachVariableStatementSyntax node) => Loop(node);

    private void Loop(CommonForEachStatementSyntax node)
    {
        var info = _model.GetForEachStatementInfo(node);
        foreach (var method in new ISymbol?[] { info.GetEnumeratorMethod, info.MoveNextMethod, info.CurrentProperty, info.DisposeMethod })
            Refer(method, Line(node));
        DefaultVisit(node);
    }

    public override void VisitUsingStatement(UsingStatementSyntax node)
    {
        Dispose(node.Expression ?? node.Declaration?.Variables.FirstOrDefault()?.Initializer?.Value, node.AwaitKeyword, Line(node));
        DefaultVisit(node);
    }

    public override void VisitLocalDeclarationStatement(LocalDeclarationStatementSyntax node)
    {
        if (node.UsingKeyword != default)
            Dispose(node.Declaration.Variables[0].Initializer?.Value, node.AwaitKeyword, Line(node));
        DefaultVisit(node);
    }

    private void Dispose(ExpressionSyntax? resource, SyntaxToken await, int line)
    {
        if (resource is null || _model.GetTypeInfo(resource).Type is not INamedTypeSymbol { TypeKind: TypeKind.Class or TypeKind.Struct } type)
            return;
        var (contract, name) = await == default ? ("System.IDisposable", "Dispose") : ("System.IAsyncDisposable", "DisposeAsync");
        var method = _unit.Compilation.GetTypeByMetadataName(contract)?.GetMembers(name).FirstOrDefault();
        Refer(method is null ? null : type.FindImplementationForInterfaceMember(method), line);
    }
}
