using System.Diagnostics.CodeAnalysis;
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
    private readonly TextFlow _flow = new(solution, file, model);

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
        if (type is { Name: Definition, TypeKind: not TypeKind.Error, ContainingNamespace.Name: "Dapper" } && !IsScanned(type))
        {
            IsDefinition(node, owner);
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

    private bool IsText(ExpressionSyntax expression) =>
        TextValue.Of(expression, model, file, solution) is not null || _flow.Of(expression).All.Any(t => t.IsKnown);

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
        var types = Types(holder, at);
        if (TextValue.Of(expression, model, file, solution) is { } value)
        {
            Run(value, types, line, database, command, owner);
            return;
        }
        var texts = _flow.Of(expression);
        if (!texts.All.Any(t => t.IsKnown))
        {
            result.Report(owner, "dynamic_sql", $"the text of {command} is not constant", line);
            return;
        }
        if (texts.IsCut)
            result.Report(owner, "dynamic_sql", $"the text of {command} has too many forms; only some are analyzed", line);
        else if (texts.All.Any(t => !t.IsWhole))
            result.Report(owner, "dynamic_sql", $"only parts of the text of {command} are constant", line);
        foreach (var text in texts.All.Where(t => t.IsWhole || (t.IsKnown && !types.Contains(StoredProcedure) && !types.Contains(TableDirect))))
            Run(text.Broken(), types, line, database, command, owner);
    }

    private void Run(TextValue value, List<int?> types, int line, string? database, string command, int? owner)
    {
        var text = value.Text;
        if (string.IsNullOrWhiteSpace(text))
            return;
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

    /// <summary>The description that Dapper takes instead of a text.</summary>
    private const string Definition = "CommandDefinition";

    /// <summary>Other libraries, for example parsers, have methods with these names too.</summary>
    private static readonly string[] CommonNames = ["FromSql", "SqlQuery"];

    /// <summary>Methods of Entity Framework that get SQL. Some also have a form with `Async`.</summary>
    private static readonly HashSet<string> EntityFramework =
    [
        "ExecuteSql", "ExecuteSqlRaw", "ExecuteSqlInterpolated", "ExecuteSqlCommand", "ExecuteStoreCommand", "ExecuteStoreQuery",
        "FromSqlRaw", "FromSqlInterpolated", "SqlQueryRaw", .. CommonNames,
    ];

    /// <summary>What helpers such as `SqlHelper` call their methods.</summary>
    private static readonly HashSet<string> Helpers = new(StringComparer.OrdinalIgnoreCase)
    {
        "ExecuteNonQuery", "ExecuteScalar", "ExecuteReader", "ExecuteXmlReader", "ExecuteDataSet", "ExecuteDataTable", "FillDataSet",
    };

    private static readonly HashSet<string> Dapper =
        ["Execute", "Query", "QueryFirst", "QueryFirstOrDefault", "QuerySingle", "QuerySingleOrDefault", "QueryMultiple"];

    /// <summary>Evidence for package APIs when the assemblies are missing.</summary>
    private readonly Lazy<HashSet<string>> _imports = new(() => model.SyntaxTree.GetRoot()
        .DescendantNodes(n => n is CompilationUnitSyntax or BaseNamespaceDeclarationSyntax)
        .OfType<UsingDirectiveSyntax>().Select(u => u.NamespaceOrType.ToString()).ToHashSet(StringComparer.Ordinal));

    /// <summary>A class that looks like a command, but whose provider is not known.</summary>
    public bool IsUnknownCommand(BaseObjectCreationExpressionSyntax node, string type, int? owner)
    {
        if (type == Definition && !solution.TypeNames.Contains(type))
            return IsDefinition(node, owner);
        if (!type.EndsWith("Command", StringComparison.Ordinal) || node.ArgumentList?.Arguments is not [var first, ..]
            || model.GetTypeInfo(first.Expression).Type?.SpecialType != SpecialType.System_String)
            return false;
        result.Report(owner, "unknown_command", $"{type} gets a text, but its type is unknown", file.LineAt(node.SpanStart));
        return true;
    }

    private bool IsDefinition(BaseObjectCreationExpressionSyntax node, int? owner)
    {
        if (node.ArgumentList is not { Arguments: [_, ..] arguments } || !arguments.Any(a => IsString(a.Expression) || IsUnknown(a.Expression)))
            return false;
        Unsupported(Definition, owner, file.LineAt(node.SpanStart));
        return true;
    }

    /// <summary>
    /// Whether a call runs SQL in code of a package. A method that the sources define is
    /// never one: its call is a relation, no matter whether a library or its code tells.
    /// </summary>
    /// <param name="isLast">Nothing else explains the call, although the sources use the name too.</param>
    public bool IsUnknownCall(InvocationExpressionSyntax node, IMethodSymbol? method, SymbolInfo info, int? owner, int line, bool isLast = false)
    {
        var name = method?.Name ?? NameOf(node.Expression);
        var isDefined = name is not null && solution.MethodNames.Contains(name);
        if (method is not null ? Members.IsPlatform(method.ContainingAssembly) || IsScanned(method)
            : isDefined && info.CandidateSymbols.Any(IsScanned))
            return false;

        var arguments = node.ArgumentList.Arguments.Select(a => a.Expression).ToList();
        var receiver = Receiver(node.Expression);
        var hasType = arguments.Any(a => model.GetTypeInfo(a).Type is { Name: "CommandType" } t && Members.IsPlatform(t.ContainingAssembly));
        var hasText = arguments.Any(IsString);
        var hasUnknown = arguments.Any(IsUnknown);
        var onConnection = receiver is not null && IsConnection(receiver);
        // `SqlMapper.Execute(connection, ...)` is the same as `connection.Execute(...)`.
        var isDapper = name is not null && (name.StartsWith("Execute", StringComparison.Ordinal) || name.StartsWith("Query", StringComparison.Ordinal))
            && (onConnection || arguments.Any(IsConnection)
                || (hasText && Dapper.Contains(WithoutAsync(name)) && IsDapperCall(receiver, method, isDefined)));
        if (!hasType && !(hasText && (onConnection || isDapper || IsCommandMaker(node, method))) && !(hasUnknown && isDapper)
            && !((hasText || hasUnknown) && IsPackageSql(node, name, receiver, method))
            && !(IsSqlName(name, arguments, hasText, hasUnknown)
                && (method is not null || (IsUnknownReceiver(node, receiver, name!) && (isLast || !isDefined || IsDatabase(receiver))))))
            return false;
        Unsupported(name ?? "a method", owner, line);
        return true;
    }

    /// <summary>
    /// Whether a method that is neither here nor declared gets a text that looks like SQL. It
    /// may also only log the text, so the report says no more than that.
    /// </summary>
    /// <param name="canBeScanned">Whether the call can mean a method of the sources.</param>
    public bool GetsSql(InvocationExpressionSyntax node, IMethodSymbol? method, SymbolInfo info, bool canBeScanned, int? owner, int line)
    {
        bool IsKnown(ISymbol symbol) => Members.IsPlatform(symbol.ContainingAssembly) || IsScanned(symbol);
        if (method is not null ? IsKnown(method) : canBeScanned || info.CandidateSymbols.Any(IsKnown))
            return false;
        // An extension method gets the text before the dot.
        var texts = node.ArgumentList.Arguments.Select(a => a.Expression)
            .Concat(Receiver(node.Expression) is { } receiver && IsString(receiver) ? [receiver] : []);
        if (!texts.Any(t => (IsString(t) || IsUnknown(t)) && IsSql(t)))
            return false;
        result.Report(owner, "unsupported_database_call", $"{method?.Name ?? NameOf(node.Expression) ?? "a method"} gets SQL, but its code is not analyzed", line);
        return true;
    }

    private bool IsSql(ExpressionSyntax expression)
    {
        // `"SELECT ...".Replace(...)` still is SQL.
        while (TextValue.Inner(expression, model) is { } same || IsChangedText(expression, out same))
            expression = same;
        return TextValue.Of(expression, model, file, solution) is { } value
            ? SqlText.Is(value.Text)
            : _flow.Of(expression).All.Any(t => SqlText.Is(t.Text));
    }

    private bool IsChangedText(ExpressionSyntax expression, [NotNullWhen(true)] out ExpressionSyntax? text)
    {
        text = expression is InvocationExpressionSyntax { Expression: MemberAccessExpressionSyntax access }
            && model.GetSymbolInfo(expression).Symbol is IMethodSymbol { IsStatic: false, ReturnType.SpecialType: SpecialType.System_String, ContainingType.SpecialType: SpecialType.System_String }
            ? access.Expression : null;
        return text is not null;
    }

    private void Unsupported(string name, int? owner, int line) =>
        result.Report(owner, "unsupported_database_call", $"{name} runs SQL in code that is not analyzed", line);

    private bool IsScanned(ISymbol symbol) => !Members.IsPlatform(symbol.ContainingAssembly)
        && (symbol.ContainingAssembly is ISourceAssemblySymbol || solution.Builders(symbol.ContainingAssembly.Name).Count > 0);

    private static string? NameOf(ExpressionSyntax called) => called switch
    {
        MemberAccessExpressionSyntax access => access.Name.Identifier.ValueText,
        MemberBindingExpressionSyntax binding => binding.Name.Identifier.ValueText,
        SimpleNameSyntax simple => simple.Identifier.ValueText,
        _ => null,
    };

    /// <summary>What a method is called on, also with `?.`.</summary>
    private static ExpressionSyntax? Receiver(ExpressionSyntax called) => called switch
    {
        MemberAccessExpressionSyntax access => access.Expression,
        MemberBindingExpressionSyntax => called.Ancestors().OfType<ConditionalAccessExpressionSyntax>()
            .FirstOrDefault(c => c.WhenNotNull.Span.Contains(called.Span))?.Expression,
        _ => null,
    };

    private static string WithoutAsync(string name) =>
        name.EndsWith("Async", StringComparison.Ordinal) ? name[..^"Async".Length] : name;

    private bool IsConnection(ExpressionSyntax expression) => Is(model.GetTypeInfo(expression).Type, "Connection");

    private bool IsString(ExpressionSyntax expression) => model.GetTypeInfo(expression).Type is { } type
        && (type.SpecialType == SpecialType.System_String || (type.Name == "FormattableString" && Members.IsPlatform(type.ContainingAssembly)));

    /// <summary>Whether a value may be a text. A definition has its own gap.</summary>
    private bool IsUnknown(ExpressionSyntax expression) => model.GetTypeInfo(expression).Type is null or { TypeKind: TypeKind.Error, Name: not Definition }
        && expression is not (LiteralExpressionSyntax or AnonymousFunctionExpressionSyntax);

    private bool IsDapperCall(ExpressionSyntax? receiver, IMethodSymbol? method, bool isDefined)
    {
        if (method is not null)
            return method.ContainingNamespace.ToDisplayString() == "Dapper";
        if (receiver is null || !IsUnknown(receiver) || !_imports.Value.Contains("Dapper"))
            return false;
        // An unrelated Execute in the solution says nothing about an unknown provider.
        var type = model.GetTypeInfo(receiver).Type;
        if (type is null || type.Name is "" or "var")
            return !isDefined;
        // Known providers already went through IsConnection. A qualified name
        // outside that set needs a specific match, not just a common suffix.
        return Qualifier(type) is { } prefix
            ? prefix == "FirebirdSql.Data.FirebirdClient" && type.Name == "FbConnection"
            : type.Name.EndsWith("Connection", StringComparison.Ordinal);
    }

    // A missing namespace may partly be represented as an error type.
    // ContainingSymbol retains the entire qualifier in that case.
    private static string? Qualifier(ITypeSymbol type) =>
        type.ContainingSymbol is { } symbol and not INamespaceSymbol { IsGlobalNamespace: true }
            ? symbol.ToDisplayString() : null;

    private static bool MatchesPackage(ITypeSymbol type, string package) =>
        Qualifier(type) is not { } prefix || prefix == package || prefix.StartsWith(package + ".", StringComparison.Ordinal);

    /// <summary>Match the declaring package or the missing receiver type, never just a method name.</summary>
    private bool IsPackageSql(InvocationExpressionSyntax node, string? name, ExpressionSyntax? receiver, IMethodSymbol? method)
    {
        var package = name switch
        {
            "GetStoredProcCommand" => "Microsoft.Practices.EnterpriseLibrary.Data",
            "ExecuteCommand" or "ExecuteQuery" => "System.Data.Linq",
            "CreateSQLQuery" => "NHibernate",
            _ => null,
        };
        if (package is null)
            return false;
        if (method is not null)
            return method.ContainingNamespace.ToDisplayString() == package;
        // A generated LINQ to SQL context can inherit the method from a
        // missing DataContext and call it with or without an explicit this.
        var type = receiver is not null ? model.GetTypeInfo(receiver).Type
            : node.Expression is SimpleNameSyntax ? model.GetEnclosingSymbol(node.SpanStart)?.ContainingType : null;
        while (type is not null && type.TypeKind != TypeKind.Error)
            type = type.BaseType;
        if (type is null)
            return false;
        if (type.Name is "" or "var")
            return receiver is not null && IsPackageValue(receiver, package);
        if (!MatchesPackage(type, package))
            return false;
        return name switch
        {
            "GetStoredProcCommand" => type.Name.EndsWith("Database", StringComparison.Ordinal),
            "ExecuteCommand" or "ExecuteQuery" => type.Name.EndsWith("DataContext", StringComparison.Ordinal),
            "CreateSQLQuery" => type.Name is "ISession" or "IStatelessSession" or "Session" or "StatelessSession",
            _ => false,
        };
    }

    private bool IsPackageValue(ExpressionSyntax receiver, string package)
    {
        var value = model.GetSymbolInfo(receiver).Symbol is { } symbol ? TextValue.FixedValue(symbol) : receiver;
        if (value is InvocationExpressionSyntax call && Receiver(call.Expression) is { } factory)
        {
            var maker = NameOf(call.Expression);
            if (package == "Microsoft.Practices.EnterpriseLibrary.Data" && maker == "CreateDatabase")
                return factory.ToString() is "DatabaseFactory" or "Microsoft.Practices.EnterpriseLibrary.Data.DatabaseFactory"
                    or "global::Microsoft.Practices.EnterpriseLibrary.Data.DatabaseFactory";
            if (package == "NHibernate" && maker is "OpenSession" or "OpenStatelessSession")
            {
                var type = solution.Model(factory.SyntaxTree).GetTypeInfo(factory).Type;
                if (type is null || type.Name is "" or "var")
                    return factory is IdentifierNameSyntax;
                return type.Name is "ISessionFactory" or "SessionFactory" && MatchesPackage(type, package);
            }
            // A using directive alone does not identify an unrelated factory.
            return false;
        }
        return value is not MemberAccessExpressionSyntax && _imports.Value.Contains(package);
    }

    private static bool IsSqlName(string? name, List<ExpressionSyntax> arguments, bool hasText, bool hasUnknown)
    {
        if (name is null)
            return false;
        name = WithoutAsync(name);
        // A real command has these methods too, but gives them no text.
        return EntityFramework.Contains(name) ? hasText || hasUnknown
            : Helpers.Contains(name) && (hasText || (hasUnknown && arguments.Count > 1));
    }

    /// <summary>Whether a package that is not here can explain the call.</summary>
    private bool IsUnknownReceiver(InvocationExpressionSyntax node, ExpressionSyntax? receiver, string name)
    {
        if (receiver is null)
            return true;
        var type = model.GetTypeInfo(receiver).Type;
        if (type is not null and not { TypeKind: TypeKind.Error or TypeKind.Dynamic })
            return HasUnknownBase(type) || type.AllInterfaces.Append(type).Any(i => i.Name == "IQueryable" && Members.IsPlatform(i.ContainingAssembly));
        if (!CommonNames.Contains(name))
            return true;
        var known = type?.Name is { Length: > 0 } and not "var" ? type.Name
            // Otherwise the name can be a property of the unknown base.
            : receiver is SimpleNameSyntax simple && model.GetSymbolInfo(simple).Symbol is null
                && node.FirstAncestorOrSelf<TypeDeclarationSyntax>() is { } around && !HasUnknownBase(model.GetDeclaredSymbol(around))
                    ? simple.Identifier.ValueText
                    : null;
        return known is null || new[] { "Database", "DbSet", "Context", "Quer" }.Any(known.Contains);
    }

    private static bool HasUnknownBase(ITypeSymbol? type)
    {
        for (; type is not null; type = type.BaseType)
        {
            if (type.TypeKind == TypeKind.Error || type.Interfaces.Any(i => i.TypeKind == TypeKind.Error))
                return true;
        }
        return false;
    }

    /// <summary>`context.Database` of Entity Framework.</summary>
    private static bool IsDatabase(ExpressionSyntax? receiver) => receiver is not null && NameOf(receiver) == "Database";

    /// <summary>`DbCommand command = database.GetStoredProcCommand("...")`</summary>
    private bool IsCommandMaker(InvocationExpressionSyntax node, IMethodSymbol? method)
    {
        if (method is not null)
            return IsCommand(method.ReturnType);
        return node.Parent switch
        {
            EqualsValueClauseSyntax { Parent.Parent: VariableDeclarationSyntax variable } => !variable.Type.IsVar && IsCommand(model.GetTypeInfo(variable.Type).Type),
            AssignmentExpressionSyntax assignment => IsCommand(model.GetTypeInfo(assignment.Left).Type),
            _ => false,
        };
    }
}
