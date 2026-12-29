using System.Collections.Immutable;
using System.Globalization;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using Microsoft.CodeAnalysis.FlowAnalysis;
using Microsoft.CodeAnalysis.Operations;
using Microsoft.CodeAnalysis.Text;
using State = System.Collections.Immutable.ImmutableDictionary<Microsoft.CodeAnalysis.ISymbol, Nex.CSharp.Texts>;

namespace Nex.CSharp;

/// <summary>What an expression can be, in the order in which it was found.</summary>
/// <param name="IsCut">There are more than these.</param>
internal sealed record Texts(ImmutableArray<TextValue> All, bool IsCut)
{
    /// <summary>For each value. Combinations grow fast, and a loop has no end.</summary>
    private const int Max = 16;

    /// <summary>Much longer than any SQL that a program puts together.</summary>
    private const int MaxLength = 256 * 1024;

    public static Texts Of(params TextValue[] all) => new([.. all], false);

    public Texts Or(Texts other)
    {
        var all = All.ToBuilder();
        var known = All.Select(t => t.Key).ToHashSet();
        var isCut = IsCut || other.IsCut;
        foreach (var text in other.All.Where(t => known.Add(t.Key)))
        {
            if (all.Count < Max)
                all.Add(text);
            else
                isCut = true;
        }
        return all.Count == All.Length && isCut == IsCut ? this : new Texts(all.ToImmutable(), isCut);
    }

    public Texts Then(Texts other)
    {
        var found = new Texts([], IsCut || other.IsCut);
        foreach (var first in All)
        {
            foreach (var second in other.All)
                found = found.Or(Of(first.Length + second.Length > MaxLength ? TextValue.Unknown(1) : first.Then(second)));
        }
        return found;
    }

    public Texts At(int line) => new([.. All.Select(t => t.At(line))], IsCut);
}

/// <summary>
/// Follows variables through a method in the order in which it runs, for text that is not the
/// same in every run. What is not known stays in the text as a mark of its own.
/// </summary>
internal sealed class TextFlow(Solution solution, SourceFile file, SemanticModel model)
{
    private const int MaxDepth = 20;

    private static readonly State Nothing = ImmutableDictionary.Create<ISymbol, Texts>(SymbolEqualityComparer.Default);

    private readonly Dictionary<SyntaxNode, Method?> _methods = [];
    private readonly Dictionary<ExpressionSyntax, List<(ISymbol Symbol, int End)>> _changes = [];
    private readonly Dictionary<ISymbol, bool> _followed = new(SymbolEqualityComparer.Default);

    public Texts Of(ExpressionSyntax expression) => Of(expression, 0);

    private Texts Of(ExpressionSyntax expression, int depth) =>
        Read(expression, expression, MethodOf(expression, depth)?.Before(expression) ?? Nothing, depth);

    // ---- Expressions ---------------------------------------------------------------------

    /// <param name="whole">The expression that this one is a part of.</param>
    /// <param name="state">The values before anything in it runs.</param>
    private Texts Read(ExpressionSyntax expression, ExpressionSyntax whole, State state, int depth)
    {
        var line = LineOf(expression);
        var unknown = Texts.Of(IsNumber(expression) ? TextValue.UnknownNumber(line) : TextValue.Unknown(line));
        if (depth > MaxDepth)
            return unknown;
        Texts Next(ExpressionSyntax inner) => Read(inner, whole, state, depth + 1);
        Texts Join(IEnumerable<Texts> parts) => parts.Aggregate(Texts.Of(TextValue.Of("", line)), (all, part) => all.Then(part));

        switch (expression)
        {
            case ParenthesizedExpressionSyntax inner:
                return Next(inner.Expression);
            case PostfixUnaryExpressionSyntax { RawKind: (int)SyntaxKind.SuppressNullableWarningExpression } sure:
                return Next(sure.Operand);
            case LiteralExpressionSyntax { Token: { Value: string } token }:
                return Texts.Of(TextValue.Literal(token, token.ValueText, file));
            case InterpolatedStringExpressionSyntax interpolated:
                return Join(interpolated.Contents.Select(content => content switch
                {
                    InterpolatedStringTextSyntax text => Texts.Of(TextValue.Literal(text.TextToken, text.TextToken.ValueText, file)),
                    InterpolationSyntax { AlignmentClause: null, FormatClause: null } hole => Next(hole.Expression),
                    _ => unknown,
                }));
            case BinaryExpressionSyntax { RawKind: (int)SyntaxKind.AddExpression } sum when IsJoined(sum):
                var terms = new Stack<ExpressionSyntax>([sum.Right]);
                var left = sum.Left;
                while (left is BinaryExpressionSyntax { RawKind: (int)SyntaxKind.AddExpression } more && IsJoined(more))
                {
                    terms.Push(more.Right);
                    left = more.Left;
                }
                return Join(terms.Prepend(left).Select(Next));
            case ConditionalExpressionSyntax choice:
                return Next(choice.WhenTrue).Or(Next(choice.WhenFalse));
            case BinaryExpressionSyntax { RawKind: (int)SyntaxKind.CoalesceExpression } choice:
                return Next(choice.Left).Or(Next(choice.Right));
            case SwitchExpressionSyntax { Arms: { Count: > 0 } arms }:
                return arms.Select(a => Next(a.Expression)).Aggregate((all, one) => all.Or(one));
            case ThrowExpressionSyntax:
                return new Texts([], false);
            case AssignmentExpressionSyntax { RawKind: (int)SyntaxKind.SimpleAssignmentExpression } assignment:
                return Next(assignment.Right);
            case InvocationExpressionSyntax { Expression: MemberAccessExpressionSyntax access } call when IsText(model.GetSymbolInfo(access.Expression).Symbol as ITypeSymbol):
                var arguments = call.ArgumentList.Arguments;
                if (arguments.Any(a => a.NameColon is not null))
                    return unknown;
                if (access.Name.Identifier.ValueText == "Concat")
                    return Join(arguments.Select(a => Next(a.Expression)));
                return access.Name.Identifier.ValueText == "Format" ? Format([.. arguments.Select(a => a.Expression)], Next) ?? unknown : unknown;
        }

        var symbol = model.GetSymbolInfo(expression).Symbol;
        if (symbol is (ILocalSymbol { IsConst: false } or IParameterSymbol) && expression is IdentifierNameSyntax)
            return IsChanged(symbol, whole, expression.SpanStart) ? unknown : Variable(symbol, state, depth) ?? unknown;
        if (model.GetConstantValue(expression) is { HasValue: true } constant && !TextValue.IsEnum(expression, model))
            return constant.Value switch
            {
                null => Texts.Of(TextValue.Of("", line)),
                string text => Texts.Of(TextValue.Of(text, line)),
                char or int or long or short or byte => Texts.Of(TextValue.Of(Convert.ToString(constant.Value, CultureInfo.InvariantCulture)!, line)),
                _ => unknown,
            };
        if (symbol is IFieldSymbol { Name: "Empty", ContainingType.SpecialType: SpecialType.System_String })
            return Texts.Of(TextValue.Of("", line));
        // It differs between systems, but not for SQL.
        if (symbol is IPropertySymbol { Name: "NewLine", ContainingType: { Name: "Environment", ContainingNamespace.Name: "System" } } && Members.IsPlatform(symbol.ContainingAssembly))
            return Texts.Of(TextValue.Of("\n", line));
        if (symbol is not (IFieldSymbol or IPropertySymbol) || TextValue.FixedValue(symbol) is not { } value || solution.File(value.SyntaxTree) is not { } other)
            return unknown;
        // The text is elsewhere, maybe in another file. What counts is where it is used.
        var flow = other == file ? this : new TextFlow(solution, other, solution.Model(value.SyntaxTree));
        return flow.Of(value, depth + 1).At(line);
    }

    private int LineOf(SyntaxNode node) => file.LineAt(node.SpanStart);

    /// <summary>A number, or the text of one without a format.</summary>
    private bool IsNumber(ExpressionSyntax expression)
    {
        if (expression is InvocationExpressionSyntax { ArgumentList.Arguments.Count: 0, Expression: MemberAccessExpressionSyntax { Name.Identifier.ValueText: "ToString" } access })
            expression = access.Expression;
        var (type, converted) = (model.GetTypeInfo(expression).Type, model.GetTypeInfo(expression).ConvertedType);
        if (type is INamedTypeSymbol { OriginalDefinition.SpecialType: SpecialType.System_Nullable_T, TypeArguments: [var inner] })
            type = inner;
        // The text gets the name of an enum value.
        return converted?.TypeKind != TypeKind.Enum && type?.TypeKind != TypeKind.Enum && type?.SpecialType is >= SpecialType.System_SByte and <= SpecialType.System_Double;
    }

    private static bool IsText(ITypeSymbol? type) => type?.SpecialType == SpecialType.System_String;

    /// <summary>An operand of a type that is not here makes the type of the sum unknown too.</summary>
    private bool IsJoined(BinaryExpressionSyntax sum) => model.GetTypeInfo(sum).Type switch
    {
        { SpecialType: SpecialType.System_String } => true,
        null or { TypeKind: TypeKind.Error } => IsText(model.GetTypeInfo(sum.Right).Type) || IsText(model.GetTypeInfo(sum.Left).Type)
            || (sum.Left is BinaryExpressionSyntax { RawKind: (int)SyntaxKind.AddExpression } more && IsJoined(more)),
        _ => false,
    };

    /// <summary>`string.Format`, also with a culture as the first argument.</summary>
    private Texts? Format(List<ExpressionSyntax> arguments, Func<ExpressionSyntax, Texts> read)
    {
        ITypeSymbol? TypeOf(int i) => i < arguments.Count ? model.GetTypeInfo(arguments[i]).Type : null;
        if (!IsText(TypeOf(0)))
        {
            // What is not here can be the format as well as a culture.
            if (!IsText(TypeOf(1)) || TypeOf(0) is { TypeKind: TypeKind.Error or TypeKind.Dynamic } || (TypeOf(0) is null && !arguments[0].IsKind(SyntaxKind.NullLiteralExpression)))
                return null;
            arguments.RemoveAt(0);
        }
        // A list of values that was made elsewhere.
        var isList = arguments.Count == 2 && model.GetTypeInfo(arguments[1]).Type is null or IArrayTypeSymbol;
        var values = isList ? [] : arguments.Skip(1).Select(read).ToList();
        var found = new Texts([], false);
        var formats = read(arguments[0]);
        var line = LineOf(arguments[0]);
        foreach (var format in formats.All)
        {
            var all = Texts.Of(TextValue.Of("", line));
            foreach (var (part, index) in format.Fields())
                all = all.Then(part is not null ? Texts.Of(part) : index is { } i && i < values.Count ? values[i] : Texts.Of(TextValue.Unknown(line)));
            found = found.Or(all);
        }
        return found with { IsCut = found.IsCut || formats.IsCut };
    }

    // ---- Variables -----------------------------------------------------------------------

    private Texts? Variable(ISymbol symbol, State state, int depth)
    {
        if (!IsFollowed(symbol))
            return null;
        if (state.TryGetValue(symbol, out var texts))
            return texts;
        // A nested function can see the variable. Then it must have only one value.
        return symbol is ILocalSymbol && TextValue.FixedValue(symbol) is { } value ? Of(value, depth + 1) : null;
    }

    /// <summary>
    /// Whether the expression changes the variable before it reads it at a place, as in
    /// `(s = "...") + s`. With a condition inside, its parts do not run in one piece, so
    /// nothing tells the values before it.
    /// </summary>
    private bool IsChanged(ISymbol symbol, ExpressionSyntax whole, int place)
    {
        if (!_changes.TryGetValue(whole, out var found))
        {
            var inner = whole;
            // `x = s = ...` changes them when all the rest is done.
            while (inner is ParenthesizedExpressionSyntax or AssignmentExpressionSyntax)
                inner = inner is AssignmentExpressionSyntax outer ? outer.Right : ((ParenthesizedExpressionSyntax)inner).Expression;
            var changes = inner.DescendantNodes().OfType<AssignmentExpressionSyntax>()
                .Select(a => (Symbol: a.Left is IdentifierNameSyntax id ? Used(id) : null, a.Span.End)).Where(c => c.Symbol is not null).ToList();
            var isSplit = changes.Count > 0 && inner.DescendantNodesAndSelf().Any(n => n is ConditionalExpressionSyntax or ConditionalAccessExpressionSyntax or SwitchExpressionSyntax
                || n.IsKind(SyntaxKind.CoalesceExpression) || n.IsKind(SyntaxKind.CoalesceAssignmentExpression)
                || n.IsKind(SyntaxKind.LogicalAndExpression) || n.IsKind(SyntaxKind.LogicalOrExpression));
            _changes[whole] = found = changes.ConvertAll(c => (c.Symbol!, isSplit ? 0 : c.End));
        }
        return found.Exists(c => c.End <= place && SymbolEqualityComparer.Default.Equals(c.Symbol, symbol));
    }

    /// <summary>Whether every place that changes the variable is one that <see cref="Method"/> understands.</summary>
    private bool IsFollowed(ISymbol symbol)
    {
        if (_followed.TryGetValue(symbol, out var known))
            return known;
        return _followed[symbol] = symbol.DeclaringSyntaxReferences is [var reference] && reference.GetSyntax() is var declaration
            && declaration is VariableDeclaratorSyntax or ParameterSyntax
            && symbol is ILocalSymbol { RefKind: RefKind.None } or IParameterSymbol { RefKind: RefKind.None }
            && TextValue.Writes(TextValue.Scope(declaration), symbol.Name).All(id => IsPlain(id, declaration));
    }

    private static bool IsPlain(IdentifierNameSyntax target, SyntaxNode declaration)
    {
        // Another object has a member with that name.
        if (target.Parent is MemberAccessExpressionSyntax access && access.Name == target)
            return true;
        return target.Parent is AssignmentExpressionSyntax { RawKind: (int)SyntaxKind.SimpleAssignmentExpression or (int)SyntaxKind.AddAssignmentExpression }
            && FunctionOf(target) == FunctionOf(declaration)
            // It runs on every way out of its block.
            && !target.Ancestors().OfType<FinallyClauseSyntax>().Any();
    }

    private static SyntaxNode? FunctionOf(SyntaxNode node) =>
        // A parameter stands inside of its function.
        node.Ancestors().FirstOrDefault(n => n is AnonymousFunctionExpressionSyntax or LocalFunctionStatementSyntax or MemberDeclarationSyntax and not GlobalStatementSyntax);

    // ---- Methods -------------------------------------------------------------------------

    private Method? MethodOf(SyntaxNode node, int depth)
    {
        var root = node.AncestorsAndSelf().FirstOrDefault(n => n is AnonymousFunctionExpressionSyntax or LocalFunctionStatementSyntax
            or BaseMethodDeclarationSyntax or AccessorDeclarationSyntax or CompilationUnitSyntax
            or ArrowExpressionClauseSyntax { Parent: BasePropertyDeclarationSyntax }
            or EqualsValueClauseSyntax { Parent: PropertyDeclarationSyntax or VariableDeclaratorSyntax { Parent.Parent: BaseFieldDeclarationSyntax } });
        if (root is null || depth > MaxDepth)
            return null;
        if (_methods.TryGetValue(root, out var known))
            return known;
        // Also stops when a method needs itself.
        _methods[root] = null;
        return _methods[root] = GraphOf(root, depth) is { } graph ? new Method(this, graph, depth) : null;
    }

    private ControlFlowGraph? GraphOf(SyntaxNode root, int depth)
    {
        if (root is not (AnonymousFunctionExpressionSyntax or LocalFunctionStatementSyntax))
            return ControlFlowGraph.Create(root, model);
        if (root.Parent is null || MethodOf(root.Parent, depth + 1)?.Graph is not { } outer)
            return null;
        if (root is LocalFunctionStatementSyntax)
            return outer.LocalFunctions.FirstOrDefault(f => f.DeclaringSyntaxReferences.Any(r => r.GetSyntax() == root)) is { } local
                ? outer.GetLocalFunctionControlFlowGraph(local) : null;
        var operations = outer.Blocks.SelectMany(b => b.BranchValue is { } value ? b.Operations.Append(value) : b.Operations);
        return operations.SelectMany(o => o.DescendantsAndSelf()).OfType<IFlowAnonymousFunctionOperation>()
            .FirstOrDefault(f => f.Syntax == root) is { } nested ? outer.GetAnonymousFunctionControlFlowGraph(nested) : null;
    }

    /// <summary>The values of all variables at every place of one method.</summary>
    private sealed class Method
    {
        private readonly TextFlow _flow;
        private readonly int _depth;
        private readonly State?[] _starts;
        private readonly SortedSet<int> _pending = [0];
        private readonly List<(TextSpan Span, State State)> _places = [];

        public Method(TextFlow flow, ControlFlowGraph graph, int depth)
        {
            (_flow, Graph, _depth) = (flow, graph, depth);
            _starts = new State?[graph.Blocks.Length];
            _starts[0] = Nothing;
            while (_pending.Count > 0)
            {
                var block = graph.Blocks[_pending.Min];
                _pending.Remove(block.Ordinal);
                var end = Run(block, state => Fail(block, state));
                foreach (var next in new[] { block.FallThroughSuccessor?.Destination, block.ConditionalSuccessor?.Destination })
                    Reach(next, end);
            }
            foreach (var block in graph.Blocks.Where(b => _starts[b.Ordinal] is not null))
                Run(block, null);
        }

        public ControlFlowGraph Graph { get; }

        public State Before(SyntaxNode node)
        {
            var around = _places.Where(p => p.Span.Contains(node.Span)).ToList();
            var length = around.Select(p => p.Span.Length).DefaultIfEmpty(-1).Min();
            return around.Where(p => p.Span.Length == length).Select(p => p.State).DefaultIfEmpty(Nothing).Aggregate(Merge);
        }

        private State Merge(State a, State b)
        {
            foreach (var (symbol, texts) in b)
            {
                // Where a variable has no value yet, the compiler ensures that nobody reads it.
                var both = (a.GetValueOrDefault(symbol) ?? Given(symbol))?.Or(texts) ?? texts;
                if (!ReferenceEquals(both, a.GetValueOrDefault(symbol)))
                    a = a.SetItem(symbol, both);
            }
            foreach (var (symbol, texts) in a)
            {
                if (!b.ContainsKey(symbol) && Given(symbol) is { } given && texts.Or(given) is var both && !ReferenceEquals(both, texts))
                    a = a.SetItem(symbol, both);
            }
            return a;
        }

        /// <summary>A parameter has the value of the caller until it gets another one.</summary>
        private Texts? Given(ISymbol symbol) => symbol is IParameterSymbol { DeclaringSyntaxReferences: [var declaration, ..] }
            ? Texts.Of(TextValue.Unknown(_flow.LineOf(declaration.GetSyntax()))) : null;

        private void Reach(BasicBlock? block, State state)
        {
            if (block is null)
                return;
            var before = _starts[block.Ordinal];
            var after = before is null ? state : Merge(before, state);
            if (before is not null && ReferenceEquals(before, after))
                return;
            _starts[block.Ordinal] = after;
            _pending.Add(block.Ordinal);
        }

        /// <summary>Every operation can throw, so what handles it can see all values in between.</summary>
        private void Fail(BasicBlock block, State state)
        {
            for (var region = block.EnclosingRegion; region is not null; region = region.EnclosingRegion)
            {
                if (region is not { Kind: ControlFlowRegionKind.Try, EnclosingRegion: { } around })
                    continue;
                foreach (var handler in around.NestedRegions.Where(r => r != region))
                    Reach(Graph.Blocks[handler.FirstBlockOrdinal], state);
            }
        }

        private State Run(BasicBlock block, Action<State>? fail)
        {
            var state = _starts[block.Ordinal]!;
            fail?.Invoke(state);
            foreach (var operation in block.BranchValue is { } value ? block.Operations.Append(value) : block.Operations)
            {
                if (fail is null)
                    _places.Add((operation.Syntax.Span, state));
                state = Run(operation, state, fail is null);
                fail?.Invoke(state);
            }
            return state;
        }

        private State Run(IOperation operation, State state, bool isLast)
        {
            var before = state;
            foreach (var inner in operation.ChildOperations)
            {
                // `Use(s += "...", new SqlCommand(s))`
                if (isLast && !ReferenceEquals(before, state))
                    _places.Add((inner.Syntax.Span, state));
                state = Run(inner, state, isLast);
            }
            if (operation is not IAssignmentOperation)
                return state;
            var (target, value, isMore) = operation.Syntax switch
            {
                VariableDeclaratorSyntax { Initializer.Value: { } first } variable => (_flow.Declared(variable), first, false),
                AssignmentExpressionSyntax { Left: IdentifierNameSyntax id } more => (_flow.Used(id), more.Right, more.IsKind(SyntaxKind.AddAssignmentExpression)),
                _ => default,
            };
            if (target is null || !_flow.IsFollowed(target))
                return state;
            var texts = _flow.Read(value!, value!, before, _depth + 1);
            // `s += (s = "...")` reads the left side first.
            if (isMore)
                texts = ((_flow.IsChanged(target, value!, operation.Syntax.SpanStart) ? null : _flow.Variable(target, before, _depth + 1)) ?? Texts.Of(TextValue.Unknown(_flow.LineOf(operation.Syntax)))).Then(texts);
            return state.SetItem(target, texts);
        }
    }

    private ILocalSymbol? Declared(VariableDeclaratorSyntax variable) =>
        model.GetDeclaredSymbol(variable) is ILocalSymbol symbol && CanBeText(symbol.Type) ? symbol : null;

    private ISymbol? Used(IdentifierNameSyntax id) => model.GetSymbolInfo(id).Symbol switch
    {
        ILocalSymbol local when CanBeText(local.Type) => local,
        IParameterSymbol parameter when CanBeText(parameter.Type) => parameter,
        _ => null,
    };

    private static bool CanBeText(ITypeSymbol type) => IsText(type) || type.TypeKind == TypeKind.Error;
}
