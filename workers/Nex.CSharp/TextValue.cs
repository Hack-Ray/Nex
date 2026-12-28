using System.Globalization;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace Nex.CSharp;

/// <summary>
/// A text and the source line of each of its lines. Unless <see cref="TextFlow"/> made it, it
/// is the same in every run.
/// </summary>
internal sealed class TextValue
{
    private readonly record struct Part(string Text, int Line, bool HasSourceLines);

    private const int MaxDepth = 20;

    /// <summary>Stands for a part that is not known. No text has it: Unicode reserves it for use inside of programs.</summary>
    private const char Hole = '\uFDD0';

    /// <summary>Stands for a number that is not known. It brings no names or clauses.</summary>
    private const char Number = '\uFDD1';

    private readonly List<Part> _parts;

    private TextValue(List<Part> parts) => _parts = parts;

    public static TextValue Of(string text, int line) => new([new Part(text, line, false)]);

    public static TextValue Unknown(int line) => Of(Hole.ToString(), line);

    public static TextValue UnknownNumber(int line) => Of(Number.ToString(), line);

    public static TextValue Literal(SyntaxToken token, string text, SourceFile file) => new([LiteralPart(token, text, file)]);

    public bool IsWhole => !Text.AsSpan().ContainsAny(Hole, Number);

    /// <summary>Whether anything of it is known that can matter.</summary>
    public bool IsKnown => Text.Any(char.IsLetter);

    public int Length => _parts.Sum(p => p.Text.Length);

    /// <summary>Equal for the same text at the same place.</summary>
    public string Key => string.Join('\0', _parts.Select(p => $"{p.Line}:{p.Text}"));

    /// <summary>The same, but written at one line.</summary>
    public TextValue At(int line) => Of(Text, line);

    public TextValue Then(TextValue other)
    {
        if (_parts is [{ Text: "" }])
            return other;
        var (first, rest) = (_parts, other._parts);
        // Two parts that are not known are one. It is a number only if both are.
        if (first[^1].Text is [.., (Hole or Number) and var end] && rest[0].Text is [(Hole or Number) and var start, ..])
        {
            if (end == Hole || start == Number)
                rest = [rest[0] with { Text = rest[0].Text[1..] }, .. rest.Skip(1)];
            else
                first = [.. first.SkipLast(1), first[^1] with { Text = first[^1].Text[..^1] }];
        }
        return new([.. first.Where(p => p.Text.Length > 0), .. rest.Where(p => p.Text.Length > 0)]);
    }

    /// <summary>
    /// The parts of a format for `string.Format`: text, or the index of an argument. Both are
    /// null for what is not known.
    /// </summary>
    public IEnumerable<(TextValue? Text, int? Index)> Fields()
    {
        foreach (var part in _parts)
        {
            var (text, line, start) = (part.Text, part.Line, 0);
            for (var i = 0; i < text.Length; i++)
            {
                if (text[i] == '\n' && part.HasSourceLines)
                {
                    yield return (new([part with { Text = text[start..(i + 1)], Line = line++, HasSourceLines = false }]), null);
                    start = i + 1;
                }
                if (text[i] is not ('{' or '}'))
                    continue;
                yield return (Of(text[start..i], line), null);
                if (i + 1 < text.Length && text[i + 1] == text[i])
                {
                    yield return (Of(text[i].ToString(), line), null);
                    i++;
                }
                else
                {
                    var end = text.IndexOf('}', i);
                    if (end < 0)
                    {
                        yield return default;
                        yield break;
                    }
                    // A width or a format changes the value.
                    yield return (null, int.TryParse(text[(i + 1)..end], NumberStyles.None, CultureInfo.InvariantCulture, out var index) ? index : null);
                    i = end;
                }
                start = i + 1;
            }
            yield return (Of(text[start..], line), null);
        }
    }

    /// <summary>
    /// The same SQL with a new line wherever another source line goes on, so that each object
    /// is found where it is written. If a word or a quoted text goes on there, the new line
    /// comes after it. It replaces a space or stands next to a mark that is always alone.
    /// </summary>
    public TextValue Broken()
    {
        const string Alone = ",;()";
        var parts = new List<Part>();
        var end = "";
        var depth = 0;
        // The source line of the line that is written now, and whether it has a word yet.
        var (row, hasWord) = (0, false);
        var last = '\n';
        foreach (var part in _parts)
        {
            var (text, line, start) = (part.Text, part.Line, 0);
            for (var at = 0; at < text.Length; at++)
            {
                var now = text[at];
                if (last == '\n' || (last == '\r' && now != '\n'))
                    (row, hasWord) = (line, false);
                // The part has no line of its own before this, so it still is at its first one.
                if (line != row && end == "" && hasWord && now is not (Hole or Number or '\r' or '\n')
                    && (last == ' ' || now == ' ' || Alone.Contains(last) || Alone.Contains(now)))
                {
                    (row, hasWord) = (line, false);
                    if (last == ' ' && at == start)
                        parts[^1] = parts[^1] with { Text = parts[^1].Text[..^1] + "\n" };
                    else
                        parts.Add(part with { Text = text[start..(last == ' ' ? at - 1 : at)] + "\n" });
                    start = at;
                    if (last != ' ' && now == ' ')
                    {
                        start++;
                        last = '\n';
                        continue;
                    }
                }
                hasWord |= !char.IsWhiteSpace(now);
                // Where quotes and comments end. Two quotes inside of a text end it and start it again.
                var rest = text.AsSpan(at);
                var length = 1;
                if (end == "*/" && rest.StartsWith("/*"))
                    (depth, length) = (depth + 1, 2);
                else if (end != "" && rest.StartsWith(end))
                {
                    length = end.Length;
                    if (--depth <= 0)
                        end = "";
                }
                else if (end == "")
                {
                    end = rest switch
                    {
                        ['\'', ..] => "'",
                        ['"', ..] => "\"",
                        ['[', ..] => "]",
                        ['-', '-', ..] => "\n",
                        ['/', '*', ..] => "*/",
                        _ => "",
                    };
                    depth = 1;
                    length = end is "\n" or "*/" ? 2 : 1;
                }
                at += length - 1;
                last = text[at];
                if (last == '\n' && part.HasSourceLines)
                    line++;
            }
            if (start < text.Length)
                parts.Add(part with { Text = text[start..] });
        }
        return new(parts is [] ? _parts : parts);
    }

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

            if (Inner(expression, model) is { } same)
                return Next(same);
            switch (expression)
            {
                case LiteralExpressionSyntax { Token: var token } when token.Value is string:
                    return [LiteralPart(token, token.ValueText, file)];
                case InterpolatedStringExpressionSyntax interpolated:
                    var all = new List<Part>();
                    foreach (var content in interpolated.Contents)
                    {
                        var part = content switch
                        {
                            InterpolatedStringTextSyntax text => [LiteralPart(text.TextToken, text.TextToken.ValueText, file)],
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
            if (model.GetConstantValue(expression) is { HasValue: true } constant && !IsEnum(expression, model))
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
    }

    /// <summary>What has the same value as the expression: `(s)`, `s!`, `(string)s` or `s as string` of a text.</summary>
    public static ExpressionSyntax? Inner(ExpressionSyntax expression, SemanticModel model)
    {
        switch (expression)
        {
            case ParenthesizedExpressionSyntax inner:
                return inner.Expression;
            case PostfixUnaryExpressionSyntax { RawKind: (int)SyntaxKind.SuppressNullableWarningExpression } sure:
                return sure.Operand;
        }
        var cast = expression switch
        {
            CastExpressionSyntax to => to.Expression,
            BinaryExpressionSyntax { RawKind: (int)SyntaxKind.AsExpression } to => to.Left,
            _ => null,
        };
        // Another type can have a conversion that makes a new text.
        return cast is not null && model.GetTypeInfo(expression).Type?.SpecialType == SpecialType.System_String
            && model.GetTypeInfo(cast).Type?.SpecialType == SpecialType.System_String ? cast : null;
    }

    /// <summary>Its constant is a number, but a text gets its name.</summary>
    public static bool IsEnum(ExpressionSyntax expression, SemanticModel model)
    {
        static bool Is(ITypeSymbol? type) => type is { TypeKind: TypeKind.Enum }
            || type is INamedTypeSymbol { OriginalDefinition.SpecialType: SpecialType.System_Nullable_T, TypeArguments: [{ TypeKind: TypeKind.Enum }] };
        // `Kind kind = 0` is allowed.
        var type = model.GetTypeInfo(expression);
        return Is(type.Type) || Is(type.ConvertedType);
    }

    private static Part LiteralPart(SyntaxToken token, string value, SourceFile file)
    {
        var source = token.Text;
        var hasLines = source.AsSpan().IndexOfAny('\r', '\n') >= 0;
        var line = file.LineAt(token.SpanStart);
        // The content of a raw string starts below its quotes.
        var isRaw = token.Kind() is SyntaxKind.MultiLineRawStringLiteralToken or SyntaxKind.Utf8MultiLineRawStringLiteralToken;
        return new Part(value, isRaw ? line + 1 : line, hasLines);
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
                var writes = Writes(Scope(declaration), symbol.Name).Take(2).ToList();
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

    /// <summary>The member around a variable, or the file for top-level statements.</summary>
    public static SyntaxNode Scope(SyntaxNode declaration) =>
        declaration.Ancestors().First(n => n is MemberDeclarationSyntax and not GlobalStatementSyntax or CompilationUnitSyntax);

    /// <summary>
    /// Where something with that name gets a value. Names are enough: a mix-up only makes a
    /// value unknown.
    /// </summary>
    public static IEnumerable<IdentifierNameSyntax> Writes(SyntaxNode scope, string name) => scope.DescendantNodes()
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
                case PostfixUnaryExpressionSyntax { RawKind: (int)SyntaxKind.SuppressNullableWarningExpression }:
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
