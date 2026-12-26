using System.Text.RegularExpressions;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;

namespace Nex.CSharp;

/// <summary>
/// Finds the SQL that ADO.NET commands run. Every text that a command gets counts, no matter
/// whether it is run right there. Text that is not constant is a gap.
/// </summary>
internal sealed partial class Commands(Solution solution, SourceFile file, FileResult result, SemanticModel model)
{
    private const string TextProperty = "CommandText";
    private const string TypeProperty = "CommandType";
    private const int StoredProcedure = 4;
    private const int TableDirect = 512;

    /// <summary>The variable that holds a command, and the property when it is inside of another object.</summary>
    private readonly record struct Holder(object Root, string Path);

    /// <summary>A command gets a type, or the variable gets another command.</summary>
    private readonly record struct Event(Holder Holder, int Position, bool IsNew, int? Type);

    private readonly Dictionary<SyntaxNode, List<Event>> _events = [];

    // ---- Types ---------------------------------------------------------------------------

    private static bool Is(ITypeSymbol? type, string ending)
    {
        for (; type is not null; type = type.BaseType)
        {
            if (type.Name.EndsWith(ending, StringComparison.Ordinal)
                && (Platform.IsProvider(type.ContainingAssembly)
                    || (type.ContainingAssembly is not ISourceAssemblySymbol && type.ContainingNamespace?.ToDisplayString() is "System.Data.Common" or "System.Data"
                        && type.Name is var name && (name == "Db" + ending || name == "IDb" + ending))))
                return true;
            if (type is INamedTypeSymbol { TypeKind: TypeKind.Interface } contract
                && contract.AllInterfaces.Any(i => i.Name == "IDb" + ending && Members.IsPlatform(i.ContainingAssembly)))
                return true;
        }
        return false;
    }

    private static bool IsCommand(ITypeSymbol? type) => Is(type, "Command");

    /// <summary>The database that a type of a provider talks to.</summary>
    private static string? Database(ITypeSymbol? type)
    {
        for (; type is not null; type = type.BaseType)
        {
            if (Platform.Database(type.ContainingAssembly) is { } database)
                return database;
        }
        return null;
    }

    /// <summary>
    /// The database of a command or connection. For `DbCommand` and the like, the value that
    /// the variable got tells more.
    /// </summary>
    private string? Database(ExpressionSyntax? expression, SemanticModel context, int depth = 0)
    {
        expression = Inner(expression);
        if (expression is null || depth > 5)
            return null;
        if (Database(context.GetTypeInfo(expression).Type) is { } database)
            return database;
        if (expression is InvocationExpressionSyntax { Expression: MemberAccessExpressionSyntax { Name.Identifier.ValueText: "CreateCommand" } access })
            return Database(access.Expression, context, depth + 1);
        return context.GetSymbolInfo(expression).Symbol is (ILocalSymbol or IFieldSymbol or IPropertySymbol) and var symbol
            && TextValue.FixedValue(symbol) is { } value
                ? Database(value, solution.Model(value.SyntaxTree), depth + 1)
                : null;
    }

    private static ExpressionSyntax? Inner(ExpressionSyntax? expression) => expression switch
    {
        ParenthesizedExpressionSyntax inner => Inner(inner.Expression),
        CastExpressionSyntax cast => Inner(cast.Expression),
        BinaryExpressionSyntax { RawKind: (int)SyntaxKind.AsExpression } cast => Inner(cast.Left),
        PostfixUnaryExpressionSyntax { RawKind: (int)SyntaxKind.SuppressNullableWarningExpression } sure => Inner(sure.Operand),
        _ => expression,
    };

    // ---- Texts ---------------------------------------------------------------------------

    /// <summary>`new SqlCommand("...")` and `new SqlDataAdapter("...", connection)`.</summary>
    public void Created(BaseObjectCreationExpressionSyntax node, ITypeSymbol? type, int? owner)
    {
        if (type is not null && Platform.IsProvider(type.ContainingAssembly) && type.Name.EndsWith("BulkCopy", StringComparison.Ordinal))
        {
            result.Report(owner, "unsupported_database_call", $"{type.Name} writes to a table", file.LineAt(node.SpanStart));
            return;
        }
        var isAdapter = Is(type, "DataAdapter");
        if (!isAdapter && !IsCommand(type))
            return;
        var arguments = node.ArgumentList?.Arguments ?? default;
        var text = arguments.FirstOrDefault(a => a.NameColon?.Name.Identifier.ValueText is "cmdText" or "commandText" or "selectCommandText")
            ?? (arguments is [{ NameColon: null } first, ..] ? first : null);
        if (text is null || model.GetTypeInfo(text.Expression).ConvertedType is { SpecialType: not SpecialType.System_String, TypeKind: not TypeKind.Error })
            return;
        // An error type can still be a command or a connection of another provider.
        if (model.GetTypeInfo(text.Expression).Type is { TypeKind: TypeKind.Error } && !IsText(text.Expression))
        {
            result.Report(owner, "dynamic_sql", $"the text of {type!.Name} is not constant", file.LineAt(text.SpanStart));
            return;
        }
        var holder = Holding(node) ?? new Holder(node, "");
        if (isAdapter)
            holder = holder with { Path = holder.Path + ".SelectCommand" };
        Run(text.Expression, holder, node, Database(type), type!.Name, owner);
    }

    private bool IsText(ExpressionSyntax expression) => TextValue.Of(expression, model, file, solution) is not null;

    /// <summary>`command.CommandText = "..."`, also inside of an object initializer.</summary>
    public void Assigned(AssignmentExpressionSyntax node, int? owner)
    {
        var (name, receiver) = node.Left switch
        {
            MemberAccessExpressionSyntax access => (access.Name.Identifier.ValueText, access.Expression),
            IdentifierNameSyntax id => (id.Identifier.ValueText, null),
            _ => ("", null),
        };
        if (name != TextProperty)
            return;
        var line = file.LineAt(node.SpanStart);
        var symbol = model.GetSymbolInfo(node.Left).Symbol;
        if (symbol is null)
        {
            // `CommandText` is the name that all providers share.
            result.Report(owner, "unknown_command", "CommandText is set on an object of an unknown type", line);
            return;
        }
        if (!IsCommand(symbol.ContainingType))
            return;
        var creation = node.Parent is InitializerExpressionSyntax { Parent: var parent } ? parent as BaseObjectCreationExpressionSyntax : null;
        var type = (receiver ?? creation) is { } typed ? model.GetTypeInfo(typed).Type : null;
        var command = (type ?? symbol.ContainingType).Name;
        if (!node.IsKind(SyntaxKind.SimpleAssignmentExpression))
        {
            result.Report(owner, "dynamic_sql", $"the text of {command} is not constant", line);
            return;
        }
        Holder? holder;
        string? database;
        if (creation is not null)
        {
            holder = Holding(creation) ?? new Holder(creation, "");
            database = Database(type);
        }
        else if (receiver is not null)
        {
            holder = HolderOf(receiver);
            database = Database(receiver, model);
        }
        else
        {
            // Inside of a class that derives from a command, or a nested initializer.
            holder = null;
            database = Database(symbol.ContainingType);
        }
        Run(node.Right, holder ?? new Holder(node, ""), node, database, command, owner);
    }

    private void Run(ExpressionSyntax expression, Holder holder, SyntaxNode at, string? database, string command, int? owner)
    {
        var line = file.LineAt(expression.SpanStart);
        if (TextValue.Of(expression, model, file, solution) is not { } value)
        {
            result.Report(owner, "dynamic_sql", $"the text of {command} is not constant", line);
            return;
        }
        var text = value.Text;
        if (string.IsNullOrWhiteSpace(text))
            return;
        var types = Types(holder, at);
        if (types.Contains(TableDirect))
        {
            result.Report(owner, "unsupported_database_call", $"{command} uses CommandType.TableDirect", line);
        }
        else if (types.Count > 0 && types.All(t => t == StoredProcedure))
        {
            // The provider quotes nothing, but a name such as Order is no keyword here.
            if (ProcedureName().Match(text) is not { Success: true } name)
                result.Report(owner, "unknown_procedure", "the text of a stored procedure command is not a name", line);
            else
                result.Embed(owner, "EXEC " + Quoted(name), database, "", [value.FirstLine()]);
        }
        else
        {
            // A text that is only a name runs that procedure, whatever the type is.
            result.Embed(owner, text, database, text.Contains('@') ? "@name" : "", value.Lines());
        }
    }

    [GeneratedRegex("""^\s*(?:(\[(?:[^\]]|\]\])+\]|"(?:[^"]|"")+"|[\p{L}_#][\p{L}\p{Nd}_@#$]*|(?=\.))(?:\.|(?=\s*(?:;\s*\d+\s*)?$))){1,4}\s*(?:;\s*(\d+)\s*)?$""", RegexOptions.CultureInvariant)]
    private static partial Regex ProcedureName();

    private static string Quoted(Match name)
    {
        var parts = name.Groups[1].Captures.Select(c => c.Value switch
        {
            "" => "",
            ['[', .., ']'] quoted => quoted,
            ['"', .. var inner, '"'] => Bracket(inner.Replace("\"\"", "\"")),
            var plain => Bracket(plain),
        });
        return string.Join('.', parts) + (name.Groups[2].Success ? ";" + name.Groups[2].Value : "");

        static string Bracket(string part) => $"[{part.Replace("]", "]]")}]";
    }

    // ---- Command types -------------------------------------------------------------------

    /// <summary>The types that a command has around the place where it gets its text.</summary>
    private List<int?> Types(Holder holder, SyntaxNode at)
    {
        // Other methods can use a field as well, in any order.
        var isField = holder.Root is IFieldSymbol or IPropertySymbol;
        var scope = at.Ancestors().First(n => isField
            ? n is TypeDeclarationSyntax or CompilationUnitSyntax
            : n is MemberDeclarationSyntax and not GlobalStatementSyntax or CompilationUnitSyntax);
        if (!_events.TryGetValue(scope, out var all))
            _events[scope] = all = [.. scope.DescendantNodes().SelectMany(Events).OrderBy(e => e.Position)];
        var mine = all.Where(e => e.Holder == holder).ToList();
        if (!isField)
        {
            // A variable can hold one command after the other.
            var start = mine.Where(e => e.IsNew && e.Position <= at.SpanStart).Select(e => e.Position).DefaultIfEmpty(0).Last();
            var end = mine.Where(e => e.IsNew && e.Position > at.SpanStart).Select(e => e.Position).FirstOrDefault(int.MaxValue);
            mine = mine.Where(e => e.Position >= start && e.Position < end).ToList();
        }
        return mine.Where(e => !e.IsNew).Select(e => e.Type).ToList();
    }

    private IEnumerable<Event> Events(SyntaxNode node)
    {
        switch (node)
        {
            case AssignmentExpressionSyntax { Left: MemberAccessExpressionSyntax { Name.Identifier.ValueText: TypeProperty } access } typed
                when HolderOf(access.Expression) is { } holder:
                yield return new Event(holder, node.SpanStart, false, TypeOf(typed.Right));
                break;
            case AssignmentExpressionSyntax { Left: IdentifierNameSyntax { Identifier.ValueText: TypeProperty } } typed
                when node.Parent is InitializerExpressionSyntax { Parent: BaseObjectCreationExpressionSyntax created }:
                yield return new Event(Holding(created) ?? new Holder(created, ""), node.SpanStart, false, TypeOf(typed.Right));
                break;
            // `SelectCommand = { CommandType = ... }`
            case AssignmentExpressionSyntax { Left: IdentifierNameSyntax { Identifier.ValueText: TypeProperty } } typed
                when node.Parent is InitializerExpressionSyntax { Parent: AssignmentExpressionSyntax { Left: IdentifierNameSyntax property, Parent.Parent: BaseObjectCreationExpressionSyntax outer } }:
                var around = Holding(outer) ?? new Holder(outer, "");
                yield return new Event(around with { Path = $"{around.Path}.{property.Identifier.ValueText}" }, node.SpanStart, false, TypeOf(typed.Right));
                break;
            case AssignmentExpressionSyntax assignment when HolderOf(assignment.Left) is { } holder && IsHolder(assignment.Left):
                yield return new Event(holder, node.SpanStart, true, null);
                break;
            case VariableDeclaratorSyntax { Initializer: not null } variable when model.GetDeclaredSymbol(variable) is { } symbol:
                yield return new Event(new Holder(symbol, ""), node.SpanStart, true, null);
                break;
        }
    }

    private bool IsHolder(ExpressionSyntax expression) =>
        model.GetTypeInfo(expression).Type is { } type && (IsCommand(type) || Is(type, "DataAdapter"));

    private int? TypeOf(ExpressionSyntax expression) => model.GetConstantValue(expression) is { HasValue: true, Value: int type } ? type : null;

    /// <summary>The variable that gets a new object.</summary>
    private Holder? Holding(ExpressionSyntax created)
    {
        SyntaxNode node = created;
        while (node.Parent is ParenthesizedExpressionSyntax or CastExpressionSyntax)
            node = node.Parent;
        return node.Parent switch
        {
            EqualsValueClauseSyntax { Parent: VariableDeclaratorSyntax variable } when model.GetDeclaredSymbol(variable) is { } symbol => new Holder(symbol, ""),
            AssignmentExpressionSyntax assignment when assignment.Right == node => HolderOf(assignment.Left),
            _ => null,
        };
    }

    private Holder? HolderOf(ExpressionSyntax expression) => Inner(expression) switch
    {
        MemberAccessExpressionSyntax { Expression: ThisExpressionSyntax } own => Root(own),
        // `adapter.SelectCommand` belongs to the variable, a static field to itself.
        MemberAccessExpressionSyntax access when model.GetSymbolInfo(access).Symbol is { IsStatic: false }
            && HolderOf(access.Expression) is { } holder => holder with { Path = $"{holder.Path}.{access.Name.Identifier.ValueText}" },
        MemberAccessExpressionSyntax access => Root(access),
        IdentifierNameSyntax id => Root(id),
        _ => null,
    };

    private Holder? Root(ExpressionSyntax expression) =>
        model.GetSymbolInfo(expression).Symbol is (ILocalSymbol or IParameterSymbol or IFieldSymbol or IPropertySymbol) and var symbol
            ? new Holder(symbol, "")
            : null;

    // ---- What cannot be followed ---------------------------------------------------------

    /// <summary>A class that looks like a command, but whose provider is not known.</summary>
    public bool IsUnknownCommand(BaseObjectCreationExpressionSyntax node, string type, int? owner)
    {
        if (!type.EndsWith("Command", StringComparison.Ordinal) || node.ArgumentList?.Arguments is not [var first, ..]
            || model.GetTypeInfo(first.Expression).Type?.SpecialType != SpecialType.System_String)
            return false;
        result.Report(owner, "unknown_command", $"{type} gets a text, but its type is unknown", file.LineAt(node.SpanStart));
        return true;
    }

    /// <summary>Helpers of packages that run SQL, for example extension methods of a connection.</summary>
    public bool IsUnknownCall(InvocationExpressionSyntax node, IMethodSymbol? method, int? owner, int line)
    {
        if (method is not null && Members.IsPlatform(method.ContainingAssembly) && !IsCommandMaker(node, method))
            return false;
        if (method is not null && !Members.IsPlatform(method.ContainingAssembly) && !IsFromLibrary(method))
            return false;
        var name = method?.Name ?? (node.Expression as MemberAccessExpressionSyntax)?.Name.Identifier.ValueText ?? "a method";
        var types = node.ArgumentList.Arguments.Select(a => model.GetTypeInfo(a.Expression).Type).ToList();
        var receiver = (node.Expression as MemberAccessExpressionSyntax)?.Expression;
        var hasType = types.Any(t => t is { Name: "CommandType" } && Members.IsPlatform(t.ContainingAssembly));
        var hasText = types.Any(t => t?.SpecialType == SpecialType.System_String);
        var onConnection = receiver is not null && Is(model.GetTypeInfo(receiver).Type, "Connection");
        if (!hasType && !(hasText && (onConnection || IsCommandMaker(node, method))))
            return false;
        result.Report(owner, "unsupported_database_call", $"{name} runs SQL in code that is not analyzed", line);
        return true;
    }

    private static bool IsFromLibrary(IMethodSymbol method) => method.ContainingAssembly is not ISourceAssemblySymbol;

    /// <summary>`DbCommand command = database.GetStoredProcCommand("...")`</summary>
    private bool IsCommandMaker(InvocationExpressionSyntax node, IMethodSymbol? method)
    {
        if (method is not null)
            return !Members.IsPlatform(method.ContainingAssembly) && IsCommand(method.ReturnType);
        return node.Parent switch
        {
            EqualsValueClauseSyntax { Parent.Parent: VariableDeclarationSyntax variable } => !variable.Type.IsVar && IsCommand(model.GetTypeInfo(variable.Type).Type),
            AssignmentExpressionSyntax assignment => IsCommand(model.GetTypeInfo(assignment.Left).Type),
            _ => false,
        };
    }
}
