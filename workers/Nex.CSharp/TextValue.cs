using System.Globalization;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace Nex.CSharp;

/// <summary>A text that is the same in every run, and the source line of each of its lines.</summary>
internal sealed class TextValue
{
    private readonly record struct Part(string Text, int Line, bool HasSourceLines);

    private const int MaxDepth = 20;

    private readonly List<Part> _parts;

    private TextValue(List<Part> parts) => _parts = parts;

    public string Text => string.Concat(_parts.Select(p => p.Text));

    /// <summary>One source line per line of the text. Lines end like in <see cref="SourceFile"/>.</summary>
    public IReadOnlyList<int> Lines()
    {
        var lines = new List<int>();
        var isStart = true;
        var text = Text;
        var position = 0;
        foreach (var part in _parts)
        {
            var line = part.Line;
            for (var i = 0; i < part.Text.Length; i++, position++)
            {
                if (isStart)
                    lines.Add(line);
                isStart = text[position] == '\n' || (text[position] == '\r' && (position + 1 == text.Length || text[position + 1] != '\n'));
                if (isStart && part.HasSourceLines)
                    line++;
            }
        }
        if (isStart)
            lines.Add(_parts is [.., var last] ? last.HasSourceLines && lines.Count > 0 ? lines[^1] + 1 : last.Line : 1);
        return lines;
    }

    /// <summary>The line of the first character that is no space.</summary>
    public int FirstLine()
    {
        var before = Text[..^Text.TrimStart().Length];
        return Lines()[SourceFile.CountLines(before) - 1];
    }

    /// <returns>Null when any part can differ between runs or is not understood.</returns>
    public static TextValue? Of(ExpressionSyntax expression, SemanticModel model, SourceFile file, Solution solution) =>
        new Reader(solution, file).Read(expression, model, 0) is { } parts ? new TextValue(parts) : null;

    private sealed class Reader(Solution solution, SourceFile file)
    {
        public List<Part>? Read(ExpressionSyntax expression, SemanticModel model, int depth)
        {
            if (depth > MaxDepth)
                return null;
            var line = file.LineAt(expression.SpanStart);
            List<Part> One(string text) => [new Part(text, line, false)];
            List<Part>? Next(ExpressionSyntax inner) => Read(inner, model, depth + 1);

            switch (expression)
            {
                case ParenthesizedExpressionSyntax inner:
                    return Next(inner.Expression);
                case PostfixUnaryExpressionSyntax { RawKind: (int)SyntaxKind.SuppressNullableWarningExpression } sure:
                    return Next(sure.Operand);
                case LiteralExpressionSyntax { Token: var token } when token.Value is string:
                    return [Literal(token, token.ValueText)];
                case InterpolatedStringExpressionSyntax interpolated:
                    var all = new List<Part>();
                    foreach (var content in interpolated.Contents)
                    {
                        var part = content switch
                        {
                            InterpolatedStringTextSyntax text => [Literal(text.TextToken, text.TextToken.ValueText)],
                            InterpolationSyntax { AlignmentClause: null, FormatClause: null } hole => Next(hole.Expression),
                            _ => null,
                        };
                        if (part is null)
                            return null;
                        all.AddRange(part);
                    }
                    return all;
                case BinaryExpressionSyntax { RawKind: (int)SyntaxKind.AddExpression } sum
                    when model.GetTypeInfo(sum).Type?.SpecialType == SpecialType.System_String:
                    // `"a" + "b" + ...` nests to the left, once per line of a long statement.
                    var terms = new Stack<ExpressionSyntax>([sum.Right]);
                    var left = sum.Left;
                    while (left is BinaryExpressionSyntax { RawKind: (int)SyntaxKind.AddExpression } more
                        && model.GetTypeInfo(more).Type?.SpecialType == SpecialType.System_String)
                    {
                        terms.Push(more.Right);
                        left = more.Left;
                    }
                    return Join(terms.Prepend(left), Next);
            }
            // A variable of the same method usually holds the SQL itself, line by line.
            if (expression is IdentifierNameSyntax && model.GetSymbolInfo(expression).Symbol is ILocalSymbol local)
                return FixedValue(local) is { } fixedText ? Next(fixedText) : null;
            if (model.GetConstantValue(expression) is { HasValue: true } constant)
                return constant.Value switch
                {
                    null => One(""),
                    string text => One(text),
                    char or int or long or short or byte => One(Convert.ToString(constant.Value, CultureInfo.InvariantCulture)!),
                    _ => null,
                };
            var symbol = model.GetSymbolInfo(expression).Symbol;
            if (symbol is IFieldSymbol { Name: "Empty", ContainingType.SpecialType: SpecialType.System_String })
                return One("");
            if (symbol is IMethodSymbol { Name: "Concat", ContainingType.SpecialType: SpecialType.System_String } method
                && method.Parameters.All(p => p.Type.SpecialType == SpecialType.System_String || p.IsParams)
                && expression is InvocationExpressionSyntax call)
                return Join(call.ArgumentList.Arguments.Select(a => a.Expression), Next);
            if (symbol is null || FixedValue(symbol) is not { } value)
                return null;
            var parts = Read(value, solution.Model(value.SyntaxTree), depth + 1);
            // The text is elsewhere, maybe in another file. What counts is where it is used.
            return parts is null ? null : One(string.Concat(parts.Select(p => p.Text)));
        }

        private static List<Part>? Join(IEnumerable<ExpressionSyntax> expressions, Func<ExpressionSyntax, List<Part>?> read)
        {
            var all = new List<Part>();
            foreach (var expression in expressions)
            {
                if (read(expression) is not { } parts)
                    return null;
                all.AddRange(parts);
            }
            return all;
        }

        private Part Literal(SyntaxToken token, string value)
        {
            var source = token.Text;
            var hasLines = source.AsSpan().IndexOfAny('\r', '\n') >= 0;
            var line = file.LineAt(token.SpanStart);
            // The content of a raw string starts below its quotes.
            var isRaw = token.Kind() is SyntaxKind.MultiLineRawStringLiteralToken or SyntaxKind.Utf8MultiLineRawStringLiteralToken;
            return new Part(value, isRaw ? line + 1 : line, hasLines);
        }
    }

    /// <summary>The only value that a variable, field or property ever has.</summary>
    public static ExpressionSyntax? FixedValue(ISymbol symbol)
    {
        if (symbol.DeclaringSyntaxReferences is not [var reference])
            return null;
        var declaration = reference.GetSyntax();
        switch (symbol)
        {
            case ILocalSymbol when declaration is VariableDeclaratorSyntax variable:
                var scope = declaration.Ancestors().First(n => n is MemberDeclarationSyntax and not GlobalStatementSyntax or CompilationUnitSyntax);
                var writes = Writes(scope, symbol.Name).Take(2).ToList();
                return (variable.Initializer?.Value, writes) switch
                {
                    ({ } value, []) => value,
                    // Without a value at first, the compiler ensures that it was assigned.
                    (null, [{ Parent: AssignmentExpressionSyntax { RawKind: (int)SyntaxKind.SimpleAssignmentExpression } only }]) => only.Right,
                    _ => null,
                };
            case IFieldSymbol { IsReadOnly: true }:
            case IPropertySymbol { SetMethod: null, IsVirtual: false, IsAbstract: false, IsOverride: false, ContainingType.TypeKind: not TypeKind.Interface }:
                var fixedValue = declaration is PropertyDeclarationSyntax property
                    ? property.ExpressionBody?.Expression ?? property.Initializer?.Value
                        ?? (property.AccessorList?.Accessors is [{ ExpressionBody: { } body }] ? body.Expression : null)
                    : Members.Initializer(declaration);
                var isWritten = symbol.ContainingType.DeclaringSyntaxReferences.Any(r => Writes(r.GetSyntax(), symbol.Name).Any());
                return fixedValue is null || isWritten ? null : fixedValue;
            default:
                return null;
        }
    }

    /// <summary>
    /// Where something with that name gets a value. Names are enough: a mix-up only makes a
    /// value unknown.
    /// </summary>
    private static IEnumerable<IdentifierNameSyntax> Writes(SyntaxNode scope, string name) => scope.DescendantNodes()
        .OfType<IdentifierNameSyntax>().Where(id => id.Identifier.ValueText == name && IsTarget(id));

    private static bool IsTarget(ExpressionSyntax expression)
    {
        SyntaxNode node = expression;
        while (true)
        {
            switch (node.Parent)
            {
                case MemberAccessExpressionSyntax access when access.Name == node:
                case ParenthesizedExpressionSyntax:
                case TupleExpressionSyntax:
                    node = node.Parent;
                    continue;
                case ArgumentSyntax { Parent: TupleExpressionSyntax tuple }:
                    node = tuple;
                    continue;
                case ArgumentSyntax argument:
                    return !argument.RefKindKeyword.IsKind(SyntaxKind.None) && !argument.RefKindKeyword.IsKind(SyntaxKind.InKeyword);
                case AssignmentExpressionSyntax assignment:
                    return assignment.Left == node;
                case PrefixUnaryExpressionSyntax or PostfixUnaryExpressionSyntax or RefExpressionSyntax:
                    return true;
                case ForEachVariableStatementSyntax loop:
                    return loop.Variable == node;
                default:
                    return false;
            }
        }
    }
}
