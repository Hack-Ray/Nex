using Microsoft.SqlServer.TransactSql.ScriptDom;
using XScanner.Core;

namespace XScanner.Sql;

public sealed class ScriptDomSqlAnalyzer
{
    public SqlAnalysisResult Analyze(string sql, SqlAnalysisOptions options)
    {
        var parser = new TSql160Parser(initialQuotedIdentifiers: true);
        using var reader = new StringReader(sql);
        var fragment = parser.Parse(reader, out var errors);
        var diagnostics = errors.Select(e => new AnalysisDiagnostic(
            "SQL_PARSE", e.Message, AnalysisStatus.ParseFailed,
            new SourceLocation(options.SourcePath, e.Line, e.Column, e.Line, e.Column))).ToList();

        var context = new AnalysisContext(options);
        if (fragment is TSqlScript script)
            foreach (var batch in script.Batches)
                context.Walk(batch.Statements, new FlowState());

        var status = errors.Count > 0 && context.Operations.Count == 0 ? AnalysisStatus.ParseFailed : AnalysisStatus.Analyzed;
        return new SqlAnalysisResult(status, context.Operations, context.Dependencies, diagnostics.Concat(context.Diagnostics).ToArray());
    }

    private sealed class FlowState
    {
        public int PathId { get; set; }
        public int? TransactionScopeId { get; set; }
        public FlowState Copy() => new() { PathId = PathId, TransactionScopeId = TransactionScopeId };
    }

    private sealed class AnalysisContext
    {
        private readonly SqlAnalysisOptions _options;
        private int _sequence;
        private int _nextPath;
        private int _nextTransaction;
        public List<SqlOperation> Operations { get; } = [];
        public List<Dependency> Dependencies { get; } = [];
        public List<AnalysisDiagnostic> Diagnostics { get; } = [];

        public AnalysisContext(SqlAnalysisOptions options) => _options = options;

        public void Walk(StatementList? statements, FlowState state)
        {
            if (statements is not null) Walk(statements.Statements, state);
        }

        public void Walk(IEnumerable<TSqlStatement>? statements, FlowState state)
        {
            if (statements is null) return;
            foreach (var statement in statements) Walk(statement, state);
        }

        private void Walk(TSqlStatement statement, FlowState state)
        {
            switch (statement)
            {
                case BeginTransactionStatement:
                    state.TransactionScopeId = ++_nextTransaction;
                    return;
                case CommitTransactionStatement or RollbackTransactionStatement:
                    state.TransactionScopeId = null;
                    return;
                case BeginEndBlockStatement block:
                    Walk(block.StatementList, state);
                    return;
                case IfStatement branch:
                    var thenState = state.Copy(); thenState.PathId = ++_nextPath;
                    Walk(branch.ThenStatement, thenState);
                    if (branch.ElseStatement is not null) { var elseState = state.Copy(); elseState.PathId = ++_nextPath; Walk(branch.ElseStatement, elseState); }
                    return;
                case WhileStatement loop:
                    var loopState = state.Copy(); loopState.PathId = ++_nextPath; Walk(loop.Statement, loopState);
                    return;
                case TryCatchStatement tc:
                    var tryState = state.Copy(); tryState.PathId = ++_nextPath; Walk(tc.TryStatements, tryState);
                    var catchState = state.Copy(); catchState.PathId = ++_nextPath; Walk(tc.CatchStatements, catchState);
                    return;
                case SelectStatement select:
                    AddTables(select.QueryExpression, SqlOperationKind.Select, state);
                    return;
                case InsertStatement insert:
                    AddTarget(insert.InsertSpecification.Target, SqlOperationKind.Insert, state);
                    AddReadTables(insert.InsertSpecification.InsertSource, state);
                    return;
                case UpdateStatement update:
                    AddTarget(update.UpdateSpecification.Target, SqlOperationKind.Update, state);
                    AddReadTables(update.UpdateSpecification.FromClause, state, update.UpdateSpecification.Target);
                    return;
                case DeleteStatement delete:
                    AddTarget(delete.DeleteSpecification.Target, SqlOperationKind.Delete, state);
                    AddReadTables(delete.DeleteSpecification.FromClause, state, delete.DeleteSpecification.Target);
                    return;
                case MergeStatement merge:
                    AddTarget(merge.MergeSpecification.Target, SqlOperationKind.Merge, state);
                    AddReadTables(merge.MergeSpecification.TableReference, state);
                    return;
                case ExecuteStatement execute:
                    AddExecute(execute, state);
                    return;
                case CreateProcedureStatement create:
                    Walk(create.StatementList, state);
                    return;
                case AlterProcedureStatement alter:
                    Walk(alter.StatementList, state);
                    return;
                case CreateOrAlterProcedureStatement createOrAlter:
                    Walk(createOrAlter.StatementList, state);
                    return;
                case CreateViewStatement createView:
                    Walk(createView.SelectStatement, state);
                    return;
                case AlterViewStatement alterView:
                    Walk(alterView.SelectStatement, state);
                    return;
                case CreateOrAlterViewStatement createOrAlterView:
                    Walk(createOrAlterView.SelectStatement, state);
                    return;
            }
        }

        private void AddTables(TSqlFragment fragment, SqlOperationKind kind, FlowState state)
        {
            var collector = new TableCollector(); fragment.Accept(collector);
            foreach (var table in collector.Tables) Add(table.SchemaObject, kind, table.TableHints, state, table);
        }

        private void AddReadTables(TSqlFragment? fragment, FlowState state, TableReference? excluded = null)
        {
            if (fragment is null) return;
            var collector = new TableCollector(); fragment.Accept(collector);
            var excludedName = (excluded as NamedTableReference)?.SchemaObject;
            foreach (var table in collector.Tables)
                if (excludedName is null || !SameName(table.SchemaObject, excludedName)) Add(table.SchemaObject, SqlOperationKind.Select, table.TableHints, state, table);
        }

        private void AddTarget(TableReference? target, SqlOperationKind kind, FlowState state)
        {
            if (target is NamedTableReference named) Add(named.SchemaObject, kind, named.TableHints, state, named);
            else if (target is VariableTableReference variable) AddVariable(variable.Variable.Name, kind, state, variable);
        }

        private void AddExecute(ExecuteStatement execute, FlowState state)
        {
            if (execute.ExecuteSpecification?.ExecutableEntity is ExecutableProcedureReference proc &&
                proc.ProcedureReference?.ProcedureReference?.Name is { } procedureName)
            {
                Add(procedureName, SqlOperationKind.Execute, [], state, execute, DatabaseObjectType.StoredProcedure);
                return;
            }

            Diagnostics.Add(new AnalysisDiagnostic("SQL_DYNAMIC_EXEC", "Dynamic SQL detected; target unresolved.", AnalysisStatus.Unresolved, Location(execute)));
        }

        private void Add(SchemaObjectName name, SqlOperationKind kind, IList<TableHint> hints, FlowState state, TSqlFragment fragment, DatabaseObjectType? forcedType = null)
        {
            var parts = name.Identifiers.Select(x => x.Value).ToArray();
            if (parts.Length == 0) return;
            var objectName = parts[^1];
            var type = forcedType ?? (objectName.StartsWith('#') ? DatabaseObjectType.TemporaryTable : DatabaseObjectType.PermanentTable);
            var schema = parts.Length >= 2 ? parts[^2] : _options.DefaultSchema;
            var database = parts.Length >= 3 ? parts[^3] : _options.Database;
            var identity = new DatabaseObjectIdentity(DatabaseProvider.SqlServer, _options.Server, database, schema, objectName, type);
            var hintNames = hints.Select(x => x.HintKind.ToString().ToUpperInvariant()).ToHashSet(StringComparer.OrdinalIgnoreCase);
            AddOperation(identity, kind, hintNames, state, fragment);
        }

        private void AddVariable(string name, SqlOperationKind kind, FlowState state, TSqlFragment fragment) =>
            AddOperation(new DatabaseObjectIdentity(DatabaseProvider.SqlServer, _options.Server, _options.Database, null, name, DatabaseObjectType.TableVariable), kind, new HashSet<string>(), state, fragment);

        private void AddOperation(DatabaseObjectIdentity target, SqlOperationKind kind, IReadOnlySet<string> hints, FlowState state, TSqlFragment fragment)
        {
            var confidence = _options.CommandConfidence == ResolutionConfidence.Unresolved ? ResolutionConfidence.Unresolved : ResolutionConfidence.Exact;
            Operations.Add(new SqlOperation(_options.ProducedBySourceId, ++_sequence, state.PathId, state.TransactionScopeId, kind, target, hints, confidence, Location(fragment)));
            Dependencies.Add(new Dependency(_options.ProducedBySourceId, _options.SourceObject, target,
                kind == SqlOperationKind.Execute ? DependencyKind.Calls : kind == SqlOperationKind.Select ? DependencyKind.Reads : DependencyKind.Writes,
                confidence, Location(fragment)));
        }

        private SourceLocation Location(TSqlFragment f) => new(_options.SourcePath, f.StartLine, f.StartColumn, f.StartLine, f.StartColumn + Math.Max(0, f.FragmentLength));
        private static bool SameName(SchemaObjectName x, SchemaObjectName y) => string.Equals(string.Join('.', x.Identifiers.Select(i => i.Value)), string.Join('.', y.Identifiers.Select(i => i.Value)), StringComparison.OrdinalIgnoreCase);
    }

    private sealed class TableCollector : TSqlFragmentVisitor
    {
        public List<NamedTableReference> Tables { get; } = [];
        public override void ExplicitVisit(NamedTableReference node) { Tables.Add(node); base.ExplicitVisit(node); }
    }
}
