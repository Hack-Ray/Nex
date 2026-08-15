using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp.Syntax;
using XScanner.Core;

namespace XScanner.CSharp;

public sealed record ResolvedString(string? Value, ResolutionConfidence Resolution)
{
    public static ResolvedString Unresolved { get; } = new(null, ResolutionConfidence.Unresolved);
}

public sealed class StringValueResolver
{
    private const string Placeholder = "?";
    private const int MaxResolutionDepth = 64;

    public ResolvedString Resolve(ExpressionSyntax expression, SemanticModel model)
        => Resolve(expression, model, new HashSet<SyntaxNode>(), 0);

    private ResolvedString Resolve(ExpressionSyntax expression, SemanticModel model, HashSet<SyntaxNode> active, int depth)
    {
        if (depth >= MaxResolutionDepth || !active.Add(expression))
            return ResolvedString.Unresolved;

        try
        {
        var constant = model.GetConstantValue(expression);
        if (constant.HasValue && constant.Value is string text)
            return new(text, ResolutionConfidence.Exact);

        return expression switch
        {
            ParenthesizedExpressionSyntax p => Resolve(p.Expression, model, active, depth + 1),
            BinaryExpressionSyntax b when b.IsKind(Microsoft.CodeAnalysis.CSharp.SyntaxKind.AddExpression)
                => Combine(Resolve(b.Left, model, active, depth + 1), Resolve(b.Right, model, active, depth + 1)),
            InterpolatedStringExpressionSyntax i => ResolveInterpolation(i, model, active, depth + 1),
            IdentifierNameSyntax id => ResolveIdentifier(id, model, active, depth + 1),
            _ => ResolvedString.Unresolved
        };
        }
        finally
        {
            active.Remove(expression);
        }
    }

    private ResolvedString ResolveIdentifier(IdentifierNameSyntax identifier, SemanticModel model, HashSet<SyntaxNode> active, int depth)
    {
        var symbol = model.GetSymbolInfo(identifier).Symbol;
        if (symbol is ILocalSymbol local)
        {
            var usePosition = identifier.SpanStart;
            var block = identifier.Ancestors().OfType<BlockSyntax>().FirstOrDefault();
            if (block is null) return ResolvedString.Unresolved;

            ExpressionSyntax? latest = null;
            foreach (var declarator in block.DescendantNodes()
                         .OfType<VariableDeclaratorSyntax>()
                         .Where(v => v.SpanStart < usePosition &&
                                     SymbolEqualityComparer.Default.Equals(model.GetDeclaredSymbol(v), local)))
                latest = declarator.Initializer?.Value;

            foreach (var assignment in block.DescendantNodes().OfType<AssignmentExpressionSyntax>()
                         .Where(a => a.SpanStart < usePosition &&
                                     a.Left is IdentifierNameSyntax left &&
                                     SymbolEqualityComparer.Default.Equals(model.GetSymbolInfo(left).Symbol, local)))
                latest = assignment.Right;

            return latest is null ? ResolvedString.Unresolved : Resolve(latest, model, active, depth);
        }

        if (symbol is IFieldSymbol field)
        {
            if (field.HasConstantValue && field.ConstantValue is string value)
                return new(value, ResolutionConfidence.Exact);

            foreach (var syntaxRef in field.DeclaringSyntaxReferences)
                if (syntaxRef.GetSyntax() is VariableDeclaratorSyntax { Initializer.Value: { } initializer })
                    return Resolve(initializer, model.Compilation.GetSemanticModel(initializer.SyntaxTree), active, depth);
        }

        return ResolvedString.Unresolved;
    }

    private ResolvedString ResolveInterpolation(InterpolatedStringExpressionSyntax interpolation, SemanticModel model, HashSet<SyntaxNode> active, int depth)
    {
        var value = "";
        var partial = false;
        foreach (var content in interpolation.Contents)
        {
            if (content is InterpolatedStringTextSyntax text) value += text.TextToken.ValueText;
            else if (content is InterpolationSyntax item)
            {
                var resolved = Resolve(item.Expression, model, active, depth);
                if (resolved.Resolution == ResolutionConfidence.Exact) value += resolved.Value;
                else { value += Placeholder; partial = true; }
            }
        }
        return new(value, partial ? ResolutionConfidence.Partial : ResolutionConfidence.Exact);
    }

    private static ResolvedString Combine(ResolvedString left, ResolvedString right)
    {
        if (left.Resolution == ResolutionConfidence.Unresolved && right.Resolution == ResolutionConfidence.Unresolved)
            return ResolvedString.Unresolved;

        var leftValue = left.Resolution == ResolutionConfidence.Unresolved ? Placeholder : left.Value;
        var rightValue = right.Resolution == ResolutionConfidence.Unresolved ? Placeholder : right.Value;
        var resolution = left.Resolution == ResolutionConfidence.Exact && right.Resolution == ResolutionConfidence.Exact
            ? ResolutionConfidence.Exact : ResolutionConfidence.Partial;
        return new(leftValue + rightValue, resolution);
    }
}
