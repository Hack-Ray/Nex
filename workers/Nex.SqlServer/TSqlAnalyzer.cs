using System.Text.RegularExpressions;
using Microsoft.SqlServer.TransactSql.ScriptDom;

namespace Nex.SqlServer;

/// <summary>
/// Lists what a T-SQL text defines, reads, writes and executes. It works on text alone and
/// reports names as written; nex decides which objects they mean.
/// </summary>
internal static partial class TSqlAnalyzer
{
    public const string Language = "tsql";
    public const string DatabaseKind = "sqlserver";

    public static Result Analyze(int id, string text, string parameters)
    {
        var walker = new Walker();
        if (parameters is "" or "@name")
        {
            try
            {
                Parse(text, walker);
            }
            catch (Exception error) when (error is not OutOfMemoryException)
            {
                // A defect that one file triggers must not hide all others.
                Console.Error.WriteLine($"nex-sql-worker: file {id}: {error}");
                walker = new Walker();
                walker.Report("analysis_failed", "the SQL analyzer cannot process this file", 1);
            }
        }
        else
        {
            walker.Report("unsupported_parameters", $"T-SQL has no parameters like {parameters}", 1);
        }
        return new Result("result", id, Language, DatabaseKind,
            walker.Definitions, walker.References, walker.Findings, []);
    }

    private static void Parse(string text, Walker walker)
    {
        // Only sqlcmd knows "GO 5". Keep the length, so that positions stay the same.
        text = RepeatedBatch().Replace(text, m => m.Groups[1].Value + new string(' ', m.Groups[2].Length));
        var parser = new TSql160Parser(initialQuotedIdentifiers: true);
        using var reader = new StringReader(text);
        var script = parser.Parse(reader, out var errors);
        // The parser leaves out what it cannot read and continues with the next batch.
        foreach (var error in errors)
            walker.Report("parse_error", error.Message, error.Line);
        script?.Accept(walker);
    }

    [GeneratedRegex(@"^([ \t]*GO[ \t]+)(\d+)(?=[ \t]*(?:--[^\r\n]*)?\r?$)", RegexOptions.Multiline | RegexOptions.IgnoreCase)]
    private static partial Regex RepeatedBatch();
}

internal sealed class Walker : TSqlFragmentVisitor
{
    private const string DefaultSchema = "dbo";
    private static readonly string[] Tables = ["table", "view", "synonym"];
    private static readonly string[] Functions = ["function", "synonym"];
    private static readonly string[] Procedures = ["procedure", "function", "synonym"];
    private static readonly string[] AllKinds = ["table", "view", "procedure", "function", "synonym"];

    /// <summary>Procedures that run a statement given as text.</summary>
    private static readonly HashSet<string> DynamicSql = new(StringComparer.OrdinalIgnoreCase)
    {
        "sp_executesql", "sp_prepare", "sp_prepexec", "sp_cursoropen", "sp_cursorprepare", "sp_cursorprepexec",
    };

    private static readonly HashSet<string> XmlMethods = ["value", "exist", "query", "modify", "nodes"];

    /// <summary>A common table expression sees itself and the ones before it.</summary>
    private sealed record Scope(CommonTableExpression Expression, Scope? Outer);

    /// <summary>Where a write ends up. Without a name it changes no database object.</summary>
    private sealed record Target(SchemaObjectName? Name);

    // Table references that a write already covers.
    private readonly HashSet<TSqlFragment> _handled = [];
    private string? _database;
    private int? _owner;
    private IReadOnlyList<string> _schemas = [];
    private bool _inTrigger;
    private bool _inModule;
    private Scope? _scope;

    public List<Definition> Definitions { get; } = [];
    public List<Reference> References { get; } = [];
    public List<Finding> Findings { get; } = [];

    public void Report(string code, string detail, int line) =>
        Findings.Add(new Finding(_owner, code, detail, Math.Max(line, 1)));

    // ---- Objects -------------------------------------------------------------------------

    public override void ExplicitVisit(CreateProcedureStatement node) => Procedure(node);
    public override void ExplicitVisit(AlterProcedureStatement node) => Procedure(node);
    public override void ExplicitVisit(CreateOrAlterProcedureStatement node) => Procedure(node);
    public override void ExplicitVisit(CreateViewStatement node) => Module(node, "view", node.SchemaObjectName);
    public override void ExplicitVisit(AlterViewStatement node) => Module(node, "view", node.SchemaObjectName);
    public override void ExplicitVisit(CreateOrAlterViewStatement node) => Module(node, "view", node.SchemaObjectName);
    public override void ExplicitVisit(CreateFunctionStatement node) => Module(node, "function", node.Name);
    public override void ExplicitVisit(AlterFunctionStatement node) => Module(node, "function", node.Name);
    public override void ExplicitVisit(CreateOrAlterFunctionStatement node) => Module(node, "function", node.Name);
    public override void ExplicitVisit(CreateTriggerStatement node) => Trigger(node);
    public override void ExplicitVisit(AlterTriggerStatement node) => Trigger(node);
    public override void ExplicitVisit(CreateOrAlterTriggerStatement node) => Trigger(node);

    private void Procedure(ProcedureStatementBody node)
    {
        // Inside a procedure SQL Server looks in the schema of the procedure, then in dbo.
        // The other modules get no such order: only a sole match in dbo is certain there.
        var name = node.ProcedureReference.Name;
        string[] schemas = Schema(name) is { } schema && !Same(schema, DefaultSchema)
            ? [schema, DefaultSchema]
            : [DefaultSchema];
        Module(node, "procedure", name, schemas: schemas);
    }

    private void Trigger(TriggerStatementBody node)
    {
        var table = node.TriggerObject?.Name;
        // A trigger always lives in the schema of its table.
        Module(node, "trigger", node.Name, table is null ? null : Schema(table), before: () =>
        {
            _inTrigger = true;
            if (table is not null)
                Refer("FIRES_ON", Tables, table, table.StartLine);
        });
    }

    private void Module(
        TSqlStatement node,
        string kind,
        SchemaObjectName name,
        string? schema = null,
        IReadOnlyList<string>? schemas = null,
        Action? before = null)
    {
        var saved = (_owner, _schemas, _inTrigger, _inModule);
        _owner = Define(kind, name, schema) ?? _owner;
        _schemas = schemas ?? [];
        _inModule = true;
        before?.Invoke();
        node.AcceptChildren(this);
        (_owner, _schemas, _inTrigger, _inModule) = saved;
    }

    public override void ExplicitVisit(CreateTableStatement node)
    {
        var saved = _owner;
        _owner = Define("table", node.SchemaObjectName) ?? _owner;
        node.AcceptChildren(this);
        _owner = saved;
    }

    public override void ExplicitVisit(AlterTableAddTableElementStatement node)
    {
        var saved = _owner;
        _owner = Define("table", node.SchemaObjectName, partial: true) ?? _owner;
        node.AcceptChildren(this);
        _owner = saved;
    }

    public override void Visit(AlterTableStatement node) =>
        Define("table", node.SchemaObjectName, partial: true);

    public override void Visit(AlterTableSwitchStatement node) =>
        Refer("WRITES", Tables, node.TargetTable, node.TargetTable.StartLine);

    public override void Visit(ForeignKeyConstraintDefinition node) =>
        Refer("REFERENCES", ["table"], node.ReferenceTableName, node.ReferenceTableName.StartLine);

    public override void ExplicitVisit(CreateSynonymStatement node)
    {
        var saved = _owner;
        _owner = Define("synonym", node.Name) ?? _owner;
        Refer("REFERENCES", AllKinds, node.ForName, node.ForName.StartLine);
        _owner = saved;
    }

    /// <summary>Deployment scripts drop objects before they create them; that is no dependency.</summary>
    public override void Visit(DropTableStatement node)
    {
        if (!_inModule)
            return;
        foreach (var name in node.Objects)
            Refer("DROPS", ["table"], name, name.StartLine);
    }

    public override void Visit(MethodSpecifier node) =>
        Report("external_code", "the body is in a .NET assembly", node.StartLine);

    public override void Visit(UseStatement node) => _database = node.DatabaseName.Value;

    private int? Define(string kind, SchemaObjectName name, string? schema = null, bool partial = false)
    {
        if (IsTemporary(name))
            return null;
        Definitions.Add(new Definition(kind, Text(name.DatabaseIdentifier) ?? _database,
            Schema(name) ?? schema, name.BaseIdentifier.Value, name.StartLine, partial));
        return Definitions.Count - 1;
    }

    // ---- Statements ----------------------------------------------------------------------

    public override void ExplicitVisit(SelectStatement node)
    {
        if (node.Into is { } into)
            Refer("WRITES", Tables, into, into.StartLine);
        Statement(node);
    }

    public override void ExplicitVisit(InsertStatement node) => Statement(node);
    public override void ExplicitVisit(UpdateStatement node) => Statement(node);
    public override void ExplicitVisit(DeleteStatement node) => Statement(node);
    public override void ExplicitVisit(MergeStatement node) => Statement(node);

    private void Statement(StatementWithCtesAndXmlNamespaces node)
    {
        var saved = _scope;
        foreach (var expression in node.WithCtesAndXmlNamespaces?.CommonTableExpressions ?? [])
        {
            _scope = new Scope(expression, _scope);
            expression.AcceptChildren(this);
            _handled.Add(expression);
        }
        node.AcceptChildren(this);
        _scope = saved;
    }

    public override void ExplicitVisit(CommonTableExpression node)
    {
        if (!_handled.Contains(node))
            node.AcceptChildren(this);
    }

    public override void ExplicitVisit(InsertSpecification node)
    {
        Write(node.Target, null);
        node.AcceptChildren(this);
    }

    public override void ExplicitVisit(UpdateSpecification node)
    {
        Write(node.Target, node.FromClause);
        node.AcceptChildren(this);
    }

    public override void ExplicitVisit(DeleteSpecification node)
    {
        Write(node.Target, node.FromClause);
        node.AcceptChildren(this);
    }

    public override void ExplicitVisit(MergeSpecification node)
    {
        Write(node.Target, null);
        node.AcceptChildren(this);
    }

    public override void ExplicitVisit(OutputIntoClause node)
    {
        Write(node.IntoTable, null);
        node.AcceptChildren(this);
    }

    public override void Visit(TruncateTableStatement node) =>
        Refer("WRITES", Tables, node.TableName, node.TableName.StartLine);

    public override void Visit(BulkInsertStatement node) =>
        Refer("WRITES", Tables, node.To, node.To.StartLine);

    public override void Visit(InsertBulkStatement node) =>
        Refer("WRITES", Tables, node.To, node.To.StartLine);

    public override void ExplicitVisit(ExecuteSpecification node)
    {
        var line = node.ExecutableEntity.StartLine;
        var procedure = node.ExecutableEntity as ExecutableProcedureReference;
        var reference = procedure?.ProcedureReference;
        if (node.LinkedServer is { } server)
            Report("linked_server", $"EXEC AT {server.Value}", line);
        else if (procedure?.AdHocDataSource is not null)
            Report("external_data", "OPENDATASOURCE", line);
        else if (reference?.ProcedureVariable is { } variable)
            Report("dynamic_sql", $"EXEC {variable.Name}", line);
        else if (reference?.ProcedureReference?.Name is not { } name)
            Report("dynamic_sql", "EXEC (...)", line);
        else if (DynamicSql.Contains(name.BaseIdentifier.Value))
            Report("dynamic_sql", $"EXEC {name.BaseIdentifier.Value}", name.StartLine);
        else
            Refer("EXECUTES", Procedures, name, name.StartLine);
        node.AcceptChildren(this);
    }

    public override void Visit(FunctionCall node)
    {
        // Built-in functions have no schema. `a.b.f()` can also be a method of a column.
        if (node.CallTarget is not MultiPartIdentifierCallTarget target || IsMethod(node.FunctionName, node.Parameters))
            return;
        var parts = target.MultiPartIdentifier.Identifiers;
        Refer("EXECUTES", Functions,
            parts.Count > 2 ? parts[^3].Value : null,
            parts.Count > 1 ? parts[^2].Value : null,
            parts[^1].Value,
            node.FunctionName.Value,
            node.FunctionName.StartLine);
    }

    // ---- Table sources -------------------------------------------------------------------

    public override void ExplicitVisit(NamedTableReference node)
    {
        if (!_handled.Contains(node) && !IsLocalName(node.SchemaObject, _scope))
            Refer("READS", Tables, node.SchemaObject, node.SchemaObject.StartLine);
        node.AcceptChildren(this);
    }

    public override void Visit(SchemaObjectFunctionTableReference node)
    {
        var name = node.SchemaObject;
        if (name.Identifiers.Count == 1 || !IsMethod(name.BaseIdentifier, node.Parameters))
            Refer("EXECUTES", Functions, name, name.StartLine);
    }

    public override void Visit(FullTextTableReference node) =>
        Refer("READS", Tables, node.TableName, node.TableName.StartLine);

    public override void Visit(ChangeTableChangesTableReference node) =>
        Refer("READS", Tables, node.Target, node.Target.StartLine);

    public override void Visit(ChangeTableVersionTableReference node) =>
        Refer("READS", Tables, node.Target, node.Target.StartLine);

    public override void Visit(OpenQueryTableReference node) =>
        Report("linked_server", $"OPENQUERY on {node.LinkedServer.Value}", node.StartLine);

    public override void Visit(OpenRowsetTableReference node) =>
        Report("external_data", "OPENROWSET", node.StartLine);

    public override void Visit(BulkOpenRowset node) =>
        Report("external_data", "OPENROWSET", node.StartLine);

    public override void Visit(AdHocTableReference node) =>
        Report("external_data", "OPENDATASOURCE", node.StartLine);

    private void Write(TableReference? target, FromClause? from)
    {
        if (target is null or VariableTableReference)
            return;
        if (target is not NamedTableReference named)
        {
            Report("ambiguous_target", "the statement does not write to a named table", target.StartLine);
            return;
        }
        _handled.Add(named);
        var name = named.SchemaObject;
        TableReference source = named;
        foreach (var candidate in from?.TableReferences.SelectMany(Flatten) ?? [])
        {
            // `UPDATE o ... FROM dbo.Orders o` writes to dbo.Orders.
            var alias = (candidate as TableReferenceWithAlias)?.Alias?.Value;
            if (alias is not null
                ? name.Identifiers.Count == 1 && Same(alias, name.BaseIdentifier.Value)
                : candidate is NamedTableReference other && Same(Join(other.SchemaObject), Join(name)))
            {
                source = candidate;
                _handled.Add(candidate);
                break;
            }
        }
        if (Follow(source, _scope) is not { } found)
            Report("ambiguous_target", $"{Join(name)} does not stand for exactly one table", name.StartLine);
        else if (found.Name is { } table)
            Refer("WRITES", Tables, table, name.StartLine);
    }

    /// <summary>The table behind an alias or expression, or null when it is not certain.</summary>
    private Target? Follow(TableReference source, Scope? scope)
    {
        switch (source)
        {
            case VariableTableReference:
                return new Target(null);
            case NamedTableReference named when IsLocalName(named.SchemaObject, scope):
                // Continue outside of the expression, so this always ends.
                return Find(named.SchemaObject, scope) is { } found
                    ? Follow(found.Expression.QueryExpression, found.Outer)
                    : new Target(null);
            case NamedTableReference named:
                return new Target(named.SchemaObject);
            case QueryDerivedTable derived:
                return Follow(derived.QueryExpression, scope);
            default:
                return null;
        }
    }

    private Target? Follow(QueryExpression query, Scope? scope) => query switch
    {
        QueryParenthesisExpression inner => Follow(inner.QueryExpression, scope),
        QuerySpecification { FromClause: { } from } when from.TableReferences.SelectMany(Flatten).ToList() is [var only] =>
            Follow(only, scope),
        _ => null,
    };

    private static IEnumerable<TableReference> Flatten(TableReference source) => source switch
    {
        JoinTableReference join => Flatten(join.FirstTableReference).Concat(Flatten(join.SecondTableReference)),
        JoinParenthesisTableReference inner => Flatten(inner.Join),
        OdbcQualifiedJoinTableReference odbc => Flatten(odbc.TableReference),
        _ => [source],
    };

    // ---- Names ---------------------------------------------------------------------------

    private void Refer(string kind, IReadOnlyList<string> targets, SchemaObjectName name, int line) =>
        Refer(kind, targets, Text(name.ServerIdentifier), Text(name.DatabaseIdentifier), Schema(name),
            name.BaseIdentifier.Value, line);

    private void Refer(
        string kind, IReadOnlyList<string> targets, string? server, string? database, string? schema, string name, int line)
    {
        // Temporary objects live in the session, system objects belong to SQL Server.
        if (name.StartsWith('#') || Same(schema, "sys") || Same(schema, "INFORMATION_SCHEMA"))
            return;
        if (server is not null)
        {
            Report("linked_server", string.Join('.', server, database, schema, name), line);
            return;
        }
        IReadOnlyList<string> schemas = schema is not null ? [schema] : database is not null ? [] : _schemas;
        References.Add(new Reference(_owner, kind, targets, database ?? _database, schemas, name, line));
    }

    /// <summary>Names that hide tables: common table expressions and the rows of a trigger.</summary>
    private bool IsLocalName(SchemaObjectName name, Scope? scope) =>
        name.Identifiers.Count == 1
        && (Find(name, scope) is not null
            || (_inTrigger && (Same(name.BaseIdentifier.Value, "inserted") || Same(name.BaseIdentifier.Value, "deleted"))));

    private static Scope? Find(SchemaObjectName name, Scope? scope)
    {
        while (scope is not null && !Same(scope.Expression.ExpressionName.Value, name.BaseIdentifier.Value))
            scope = scope.Outer;
        return scope;
    }

    /// <summary>XML methods look like functions with a schema, but only accept literals.</summary>
    private static bool IsMethod(Identifier name, IList<ScalarExpression> parameters) =>
        XmlMethods.Contains(name.Value) && parameters.Count > 0 && parameters.All(p => p is StringLiteral);

    private static bool IsTemporary(SchemaObjectName name) => name.BaseIdentifier.Value.StartsWith('#');

    private static string? Schema(SchemaObjectName name) => Text(name.SchemaIdentifier);

    /// <summary>`db..name` has an empty schema.</summary>
    private static string? Text(Identifier? identifier) =>
        string.IsNullOrEmpty(identifier?.Value) ? null : identifier.Value;

    private static string Join(SchemaObjectName name) => string.Join('.', name.Identifiers.Select(i => i.Value));

    private static bool Same(string? a, string? b) => string.Equals(a, b, StringComparison.OrdinalIgnoreCase);
}
