using System.Text;
using System.Text.RegularExpressions;
using Microsoft.SqlServer.TransactSql.ScriptDom;
using Nex.Worker;

namespace Nex.SqlServer;

/// <summary>
/// Lists what a T-SQL text defines, reads, writes and executes. It works on text alone and
/// reports names as written; nex decides which objects they mean.
/// </summary>
internal static partial class TSqlAnalyzer
{
    public const string Language = "tsql";
    public const string DatabaseKind = "sqlserver";

    /// <param name="database">The database that the text starts in, or null when it is unknown.</param>
    public static Result Analyze(int id, string text, string parameters, string? database)
    {
        var walker = new Walker(database);
        if (parameters is "" or "@name")
        {
            try
            {
                Parse(text, walker);
                Check(text, walker);
            }
            catch (Exception error) when (error is not OutOfMemoryException && !OwnFiles.IsFailure(error))
            {
                // A defect that one file triggers must not hide all others.
                // The message of the exception could quote the file.
                Console.Error.WriteLine($"nex-sql-worker: file {id}: {error.GetType()}\n{error.StackTrace}");
                walker = new Walker(database);
                walker.Report("analysis_failed", "the SQL analyzer cannot process this file", 1);
            }
        }
        else
        {
            walker.Report("unsupported_parameters", $"T-SQL has no parameters like {parameters}", 1);
        }
        return new Result("result", id, Language, DatabaseKind,
            walker.Definitions, walker.References, walker.Findings, [])
        {
            Surroundings = walker.Surroundings,
        };
    }

    /// <summary>Stands for a part that the program around the text did not show.</summary>
    private const char Hole = '\uFDD0';

    /// <summary>Such a part of which the program shows that it is a number.</summary>
    private const char Number = '\uFDD1';

    /// <summary>
    /// What such a part can be: a value or name, a condition, a number, or whole clauses.
    /// </summary>
    private static readonly string[] Forms = [Walker.Unknown, Walker.Unknown + "=1", "0", ""];

    private const int NumberForm = 2;

    private const int MaxAttempts = 200;

    /// <summary>
    /// Tries forms of the parts until the text has no syntax error. It goes on from the attempt
    /// that the parser understood furthest, and changes one part near the error at a time.
    /// </summary>
    private static void ParseParts(string text, Walker walker)
    {
        var parts = text.Split(Hole, Number);
        var isNumber = text.Where(c => c is Hole or Number).Select(c => c == Number).ToArray();
        var isTried = new HashSet<string>();
        // The furthest one comes first, then the one that was found first.
        var open = new PriorityQueue<IEnumerator<int[]>, (int Position, int Order)>();
        ParseError? first = null;
        var next = Array.ConvertAll(isNumber, n => n ? NumberForm : 0);
        while (true)
        {
            if (isTried.Add(string.Join(',', next)))
            {
                if (Attempt(parts, next, isNumber, walker) is not { } failed)
                    return;
                first ??= failed.Error;
                open.Enqueue(Changes(parts, next, isNumber, failed.Last).GetEnumerator(), (-failed.Position, isTried.Count));
            }
            while (open.TryPeek(out var changes, out _) && !changes.MoveNext())
                open.Dequeue();
            if (open.Count == 0 || isTried.Count >= MaxAttempts)
                break;
            next = open.Peek().Current;
        }
        walker.Report("parse_error", $"syntax error {first!.Number}; this SQL input is not analyzed", first.Line);
    }

    /// <summary>
    /// Most likely the last part before the error caused it. The parser can also blame the
    /// start of what a later part does not fit into.
    /// </summary>
    private static IEnumerable<int[]> Changes(string[] parts, int[] forms, bool[] isNumber, int last)
    {
        foreach (var part in new[] { last, last + 1, last - 1 }.Where(p => p >= 0 && p < forms.Length && !isNumber[p]))
        {
            for (var form = 0; form < Forms.Length; form++)
            {
                // Without its first word, nothing tells what a statement does.
                if (form == forms[part] || (Forms[form] == "" && StartsStatement(parts, part)))
                    continue;
                var changed = (int[])forms.Clone();
                changed[part] = form;
                yield return changed;
            }
        }
    }

    /// <returns>
    /// Null when there is no error. Otherwise also the last part before it, and its position
    /// without what stands for the parts.
    /// </returns>
    private static (ParseError Error, int Last, int Position)? Attempt(string[] parts, int[] forms, bool[] isNumber, Walker walker)
    {
        var whole = new StringBuilder(parts[0]);
        var holes = new List<(int Start, int End)>();
        for (var i = 0; i < forms.Length; i++)
        {
            holes.Add((whole.Length, whole.Length + Forms[forms[i]].Length));
            whole.Append(Forms[forms[i]]).Append(parts[i + 1]);
        }
        using var reader = new StringReader(whole.ToString());
        var script = new TSql160Parser(initialQuotedIdentifiers: true).Parse(reader, out var errors);
        if (errors.MinBy(e => e.Offset) is { } error)
        {
            var added = holes.Where(h => h.Start < error.Offset).Sum(h => Math.Min(h.End, error.Offset) - h.Start);
            return (error, holes.FindLastIndex(h => h.Start <= error.Offset), error.Offset - added);
        }
        walker.HasUnknownStart = Enumerable.Range(0, forms.Length).Any(i => StartsStatement(parts, i));
        walker.Omitted = [.. holes.Where((h, i) => !isNumber[i] && h.Start == h.End).Select(h => h.Start),
            .. script.ScriptTokenStream.Where(t => t.TokenType == TSqlTokenType.Identifier && t.Text.IndexOf(Walker.Unknown, StringComparison.Ordinal) > 0).Select(t => t.Offset)];
        script.Accept(new CutNames(whole.ToString(), holes));
        var lists = new Lists(whole.ToString(), holes);
        script.Accept(lists);
        walker.HasUnknownStart |= lists.HasUnknown;
        walker.Whole = whole.ToString();
        walker.Clauses = holes.Where((h, i) => !isNumber[i] && !script.ScriptTokenStream.Any(t => t.TokenType is TSqlTokenType.AsciiStringLiteral or TSqlTokenType.UnicodeStringLiteral
            or TSqlTokenType.SingleLineComment or TSqlTokenType.MultilineComment
            && t.Offset < h.Start && t.Offset + t.Text.Length > h.End)).ToList();
        script.Accept(walker);
        walker.Hash(script.ScriptTokenStream);
        return null;
    }

    /// <summary>
    /// Makes names unknown that a part next to them can go on with, so that `dbo.Orders` of
    /// `"dbo.Orders" + year` is no name, whatever the part was replaced with.
    /// </summary>
    private sealed class CutNames(string text, List<(int Start, int End)> holes) : TSqlFragmentVisitor
    {
        public override void Visit(MultiPartIdentifier node)
        {
            // Nothing goes on after a bracket, but another part of the name can follow.
            var isClosed = node.Identifiers is [_, .., { QuoteType: not QuoteType.NotQuoted }];
            if (IsCut(node, isClosed) || (node.Identifiers.Count == 1 && FollowsNothing(node)))
            {
                foreach (var part in node.Identifiers)
                    Forget(part);
            }
        }

        public override void Visit(Identifier node)
        {
            if (IsCut(node, node.QuoteType != QuoteType.NotQuoted))
                Forget(node);
        }

        private bool IsCut(TSqlFragment node, bool isClosed)
        {
            var end = node.StartOffset + node.FragmentLength;
            return node.StartOffset >= 0 && holes.Exists(h => h.End >= node.StartOffset && (isClosed ? h.Start < end : h.Start <= end));
        }

        /// <summary>After a part that was left out, `FROM … o` looks like `FROM o`.</summary>
        private bool FollowsNothing(TSqlFragment node) => node.StartOffset >= 0
            && holes.Exists(h => h.Start == h.End && h.End < node.StartOffset && string.IsNullOrWhiteSpace(text[h.End..node.StartOffset]));

        private static void Forget(Identifier name)
        {
            if (!name.Value.Contains(Walker.Unknown, StringComparison.Ordinal))
                name.Value += Walker.Unknown;
        }
    }

    /// <summary>Whether a list of common table expressions can have more than the ones that are here.</summary>
    private sealed class Lists(string text, List<(int Start, int End)> holes) : TSqlFragmentVisitor
    {
        public bool HasUnknown { get; private set; }

        public override void Visit(WithCtesAndXmlNamespaces node)
        {
            var end = node.StartOffset + node.FragmentLength;
            HasUnknown |= holes.Exists(h => h.Start >= node.StartOffset
                && (h.Start < end || string.IsNullOrWhiteSpace(text[end..h.Start]))
                && !node.CommonTableExpressions.Any(e => IsInside(h, e)));
        }

        /// <summary>Between the parentheses of an expression, where a part adds no other expression.</summary>
        private bool IsInside((int Start, int End) hole, CommonTableExpression expression)
        {
            var query = expression.QueryExpression.StartOffset;
            return (hole.Start >= query || string.IsNullOrWhiteSpace(text[hole.End..query])) && hole.End < expression.StartOffset + expression.FragmentLength;
        }
    }

    private static bool StartsStatement(string[] parts, int hole) =>
        parts[hole].AsSpan().TrimEnd() is [] or [.., ';'] && (hole == 0 || parts[hole].Contains(';'));

    private static void Parse(string text, Walker walker)
    {
        if (text.AsSpan().ContainsAny(Hole, Number))
        {
            ParseParts(text, walker);
            return;
        }
        // Only sqlcmd knows "GO 5". Keep the length, so that positions stay the same.
        text = RepeatedBatch().Replace(text, m => m.Groups[1].Value + new string(' ', m.Groups[2].Length));
        var parser = new TSql160Parser(initialQuotedIdentifiers: true);
        using var reader = new StringReader(text);
        // An unterminated token prevents ScriptDom from parsing even earlier batches. Without
        // hashes, the result stands for the whole file.
        // Neither lexer nor parser messages are safe to quote.
        var tokens = parser.GetTokenStream(reader, out var lexicalErrors);
        if (lexicalErrors.Count != 0)
        {
            foreach (var error in lexicalErrors)
                walker.Report("parse_error", $"syntax error {error.Number}; this SQL input is not analyzed", error.Line);
            return;
        }
        var script = parser.Parse(tokens, out var errors) as TSqlScript;
        if (script is null)
        {
            foreach (var error in errors)
                walker.Report("parse_error", $"syntax error {error.Number}; this SQL input is not analyzed", error.Line);
            return;
        }
        if (errors.Count == 0)
        {
            script.Accept(walker);
            walker.Hash(tokens);
            return;
        }

        // ScriptDom can omit a failed batch or keep only some of its statements.
        // Use its tokens (not lines of text) to find GO and USE even in omitted batches.
        var pending = new Queue<ParseError>(errors.OrderBy(e => e.Offset));
        var batch = 0;
        var useOffsets = new List<int>();
        foreach (var token in tokens)
        {
            if (token.TokenType == TSqlTokenType.Use)
                useOffsets.Add(token.Offset);
            if (token.TokenType is not (TSqlTokenType.Go or TSqlTokenType.EndOfFile))
                continue;

            // An error reported at GO belongs to the batch it terminates.
            var end = token.TokenType == TSqlTokenType.Go ? token.Offset : int.MaxValue;
            var firstBatch = batch;
            while (batch < script.Batches.Count && script.Batches[batch].StartOffset < end)
                batch++;

            var parsedUses = new HashSet<int>();
            var hasStatements = false;
            for (var index = firstBatch; index < batch; index++)
            {
                foreach (var statement in script.Batches[index].Statements)
                {
                    hasStatements = true;
                    // ScriptDom can keep the prefix of an unquoted SQLCMD name.
                    // The opening parenthesis can follow a consumed dollar sign.
                    if (statement is UseStatement use && !HasSqlCmdSuffix(text, use.DatabaseName))
                        parsedUses.Add(statement.StartOffset);
                }
            }

            var failed = pending.TryPeek(out var nextError) && nextError.Offset <= end;
            var unknownDatabase = failed && useOffsets.Any(offset => !parsedUses.Contains(offset));
            var skipped = unknownDatabase || !hasStatements;
            while (pending.TryPeek(out var error) && error.Offset <= end)
            {
                pending.Dequeue();
                var scope = skipped ? "this part is not analyzed" : "only parsed statements are analyzed";
                walker.Report("parse_error", $"syntax error {error.Number}; {scope}", error.Line);
            }
            if (unknownDatabase)
                walker.ForgetDatabase();
            if (!skipped)
            {
                for (var index = firstBatch; index < batch; index++)
                    script.Batches[index].Accept(walker);
            }
            useOffsets.Clear();
        }
        // What was skipped belongs to no definition, so a change of it is one of the file.
        walker.Hash(tokens);
    }

    private static bool HasSqlCmdSuffix(string text, Identifier name)
    {
        var end = name.StartOffset + name.FragmentLength;
        return text.AsSpan(end).StartsWith("$(", StringComparison.Ordinal)
            || (end > 0 && end < text.Length && text[end - 1] == '$' && text[end] == '(');
    }

    /// <summary>nex rejects the whole scan for a result that breaks these rules.</summary>
    private static void Check(string text, Walker walker)
    {
        var last = LineEnd().Count(text) + 1;
        var names = walker.Definitions.SelectMany(d => new[] { d.Database, d.Schema, d.Name })
            .Concat(walker.References.SelectMany(r => r.Schemas.Append(r.Database).Append(r.Name)));
        var lines = walker.Definitions.Select(d => d.Line)
            .Concat(walker.References.Select(r => r.Line))
            .Concat(walker.Findings.Select(f => f.Line));
        if (names.Contains("") || lines.Any(line => line < 1 || line > last))
            throw new InvalidDataException("the result is not valid");
    }

    [GeneratedRegex(@"\r\n|\r|\n")]
    private static partial Regex LineEnd();

    [GeneratedRegex(@"^([ \t]*GO[ \t]+)(\d+)(?=[ \t]*(?:--[^\r\n]*)?\r?$)", RegexOptions.Multiline | RegexOptions.IgnoreCase)]
    private static partial Regex RepeatedBatch();
}

internal sealed class Walker(string? database) : TSqlFragmentVisitor
{
    /// <summary>What a part of the text that nobody knows is called while it is parsed.</summary>
    public const string Unknown = "_nex_unknown_";

    /// <summary>A name without a schema may be a common table expression that is not here.</summary>
    public bool HasUnknownStart { get; set; }

    /// <summary>
    /// Where an unknown part was left out, or goes on with a name. It can be a clause that
    /// says what an UPDATE or DELETE writes to.
    /// </summary>
    public IReadOnlyList<int> Omitted { get; set; } = [];

    /// <summary>The text with what stands for the unknown parts, to look at what is next to one.</summary>
    public string Whole { get; set; } = "";

    /// <summary>Where the unknown parts are that can be clauses: no number, and not in a quoted text or a comment.</summary>
    public IReadOnlyList<(int Start, int End)> Clauses { get; set; } = [];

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

    /// <summary>Methods of xml columns and the number of their arguments. Case matters.</summary>
    private static readonly Dictionary<string, int> XmlMethods = new()
    {
        ["value"] = 2, ["exist"] = 1, ["query"] = 1, ["modify"] = 1, ["nodes"] = 1,
    };

    /// <summary>A common table expression sees itself and the ones before it.</summary>
    private sealed record Scope(CommonTableExpression Expression, Scope? Outer);

    /// <summary>Where a write ends up. Without a name it changes no database object.</summary>
    private sealed record Target(SchemaObjectName? Name);

    // Table references that a write already covers.
    private readonly HashSet<TSqlFragment> _handled = [];
    private string? _database = database;
    private bool _databaseUnknown;
    private string? _newSchema;
    private int? _owner;
    private IReadOnlyList<string> _schemas = [];
    private bool _inTrigger;
    private bool _inModule;
    private Scope? _scope;

    /// <summary>The statements that make the definitions, by the same index.</summary>
    private readonly List<TSqlFragment> _statements = [];

    public string? Surroundings { get; private set; }
    public List<Definition> Definitions { get; } = [];
    public List<Reference> References { get; } = [];
    public List<Finding> Findings { get; } = [];

    public void Report(string code, string detail, int line) =>
        Findings.Add(new Finding(_owner, code, detail.Replace(Unknown, "…"), Math.Max(line, 1)));

    /// <summary>Tell which part of a file belongs to which definition.</summary>
    public void Hash(IList<TSqlParserToken> tokens)
    {
        // Separators of batches and statements come and go with the objects around them.
        bool IsCode(TSqlParserToken token) => token.TokenType is not (TSqlTokenType.WhiteSpace
            or TSqlTokenType.SingleLineComment or TSqlTokenType.MultilineComment
            or TSqlTokenType.Go or TSqlTokenType.Semicolon or TSqlTokenType.EndOfFile);
        using var hash = new Tokens();
        var covered = new bool[tokens.Count];
        for (var i = 0; i < Definitions.Count; i++)
        {
            var (first, last) = (_statements[i].FirstTokenIndex, _statements[i].LastTokenIndex);
            // Without its place the definition stands for the whole file.
            if (first < 0 || last >= tokens.Count)
                continue;
            for (var t = first; t <= last; t++)
            {
                covered[t] = true;
                if (IsCode(tokens[t]))
                    hash.Add(tokens[t].Text);
            }
            Definitions[i] = Definitions[i] with { Content = hash.Finish() };
        }
        for (var t = 0; t < tokens.Count; t++)
        {
            if (!covered[t] && IsCode(tokens[t]))
                hash.Add(tokens[t].Text);
        }
        Surroundings = hash.Finish();
    }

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
        _owner = Define(node, kind, name, schema) ?? _owner;
        _schemas = schemas ?? [];
        _inModule = true;
        before?.Invoke();
        node.AcceptChildren(this);
        (_owner, _schemas, _inTrigger, _inModule) = saved;
    }

    /// <summary>`CREATE SCHEMA sales CREATE TABLE Orders (...)` creates sales.Orders.</summary>
    public override void ExplicitVisit(CreateSchemaStatement node)
    {
        // Without a name the schema is called like its owner.
        _newSchema = Text(node.Name) ?? Text(node.Owner);
        node.AcceptChildren(this);
        _newSchema = null;
    }

    public override void ExplicitVisit(CreateTableStatement node)
    {
        var saved = _owner;
        _owner = Define(node, "table", node.SchemaObjectName) ?? _owner;
        node.AcceptChildren(this);
        _owner = saved;
    }

    public override void ExplicitVisit(AlterTableAddTableElementStatement node)
    {
        var saved = _owner;
        _owner = Define(node, "table", node.SchemaObjectName, partial: true) ?? _owner;
        node.AcceptChildren(this);
        _owner = saved;
    }

    public override void Visit(AlterTableStatement node) =>
        Define(node, "table", node.SchemaObjectName, partial: true);

    public override void Visit(AlterTableSwitchStatement node) =>
        Refer("WRITES", Tables, node.TargetTable, node.TargetTable.StartLine);

    public override void Visit(ForeignKeyConstraintDefinition node) =>
        Refer("REFERENCES", ["table"], node.ReferenceTableName, node.ReferenceTableName.StartLine);

    public override void ExplicitVisit(CreateSynonymStatement node)
    {
        var saved = _owner;
        _owner = Define(node, "synonym", node.Name) ?? _owner;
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

    public void ForgetDatabase()
    {
        _database = null;
        _databaseUnknown = true;
    }

    public override void Visit(UseStatement node)
    {
        _database = Text(node.DatabaseName);
        if (IsUnknown(_database))
            _database = null;
        _databaseUnknown = _database is null;
    }

    // Null alone means the source's unnamed database, which nex can still resolve.
    private bool UnknownDatabase(string? database, int line)
    {
        if (database is not null || !_databaseUnknown)
            return false;
        Report("unknown_database", "the current database is unknown after a skipped batch with USE", line);
        return true;
    }

    private int? Define(TSqlFragment node, string kind, SchemaObjectName name, string? schema = null, bool partial = false)
    {
        var database = Text(name.DatabaseIdentifier);
        if (IsTemporary(name) || name.Identifiers.Any(i => IsUnknown(i.Value)) || UnknownDatabase(database, name.StartLine))
            return null;
        Definitions.Add(new Definition(partial ? _owner : null, kind, database ?? _database,
            Schema(name) ?? schema ?? _newSchema, name.BaseIdentifier.Value, name.StartLine, partial));
        _statements.Add(node);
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
        Write(node.Target, node.FromClause, CanSayTarget(node, node.SetClauses[^1]));
        node.AcceptChildren(this);
    }

    public override void ExplicitVisit(DeleteSpecification node)
    {
        Write(node.Target, node.FromClause, CanSayTarget(node, node.Target));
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

    public override void Visit(WriteTextStatement node) => Column("WRITES", node.Column);

    public override void Visit(UpdateTextStatement node)
    {
        Column("WRITES", node.Column);
        if (node.SourceColumn is { } source)
            Column("READS", source);
    }

    /// <summary>The table of `table.column`.</summary>
    private void Column(string kind, ColumnReferenceExpression column)
    {
        var parts = column.MultiPartIdentifier?.Identifiers;
        if (parts is null || parts.Count < 2 || Text(parts[^2]) is not { } table)
            Report("ambiguous_target", "the statement does not name the table of its column", column.StartLine);
        else
            Refer(kind, Tables, Part(parts, 5), Part(parts, 4), Part(parts, 3), table, column.StartLine);
    }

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
        // Built-in functions have no schema.
        if (node.CallTarget is not MultiPartIdentifierCallTarget target)
            return;
        var parts = target.MultiPartIdentifier.Identifiers;
        Refer("EXECUTES", Functions, Part(parts, 3), Part(parts, 2), Part(parts, 1),
            node.FunctionName.Value,
            node.FunctionName.StartLine,
            IsMethod(node.FunctionName, node.Parameters, parts));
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
        Refer("EXECUTES", Functions, name, name.StartLine,
            IsMethod(name.BaseIdentifier, node.Parameters, name.Identifiers.SkipLast(1).ToList()));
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

    /// <param name="canBeAlias">Whether a clause with an unknown part can say what the target is. Null when it never is an alias.</param>
    private void Write(TableReference? target, FromClause? from, bool? canBeAlias = null)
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
            Refer("WRITES", Tables, table, name.StartLine,
                canBeAlias is { } isUnknown && isUnknown && source == named && name.Identifiers.Count == 1);
    }

    /// <summary>
    /// Whether an unknown part is in the FROM of a statement or can bring one, after `last` or
    /// an OUTPUT. What stands for the part does not tell: `5` and a part can look like `50`.
    /// </summary>
    private bool CanSayTarget(UpdateDeleteSpecificationBase node, TSqlFragment last)
    {
        static int End(TSqlFragment? of) => of is null ? 0 : of.StartOffset + of.FragmentLength;
        // No FROM of the statement can follow its WHERE.
        if (Omitted.Any(o => node.WhereClause is not { } where || (o >= node.StartOffset && o < where.StartOffset)))
            return true;
        if (node.FromClause is { } from)
            return Clauses.Any(p => p.Start >= from.StartOffset && p.Start <= End(from));
        var end = Math.Max(End(last), Math.Max(End(node.OutputClause), End(node.OutputIntoClause)));
        // After `@`, a part is the name of a variable.
        var parts = Clauses.Where(p => p.Start > node.StartOffset && Whole[p.Start - 1] != '@');
        if (node.WhereClause is null)
            return parts.Any(p => p.End >= end && (p.Start <= end || string.IsNullOrWhiteSpace(Whole[end..p.Start])));
        // Before a WHERE, only a part that the statement does not need can be a clause.
        return parts.Any(p => p.End == end && (p.Start == last.StartOffset || IsValid(Whole[node.StartOffset..p.Start] + Whole[p.End..End(node)])));
    }

    private static bool IsValid(string text)
    {
        using var reader = new StringReader(text);
        new TSql160Parser(initialQuotedIdentifiers: true).Parse(reader, out var errors);
        return errors.Count == 0;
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

    private void Refer(
        string kind, IReadOnlyList<string> targets, SchemaObjectName name, int line, bool uncertain = false) =>
        Refer(kind, targets, Text(name.ServerIdentifier), Text(name.DatabaseIdentifier), Schema(name),
            name.BaseIdentifier.Value, line, uncertain);

    private void Refer(
        string kind,
        IReadOnlyList<string> targets,
        string? server,
        string? database,
        string? schema,
        string name,
        int line,
        bool uncertain = false)
    {
        // Temporary objects live in the session, system objects belong to SQL Server.
        if (name.StartsWith('#') || Same(schema, "sys") || Same(schema, "INFORMATION_SCHEMA"))
            return;
        // A name with a part that is not known can mean anything.
        if (IsUnknown(name) || IsUnknown(schema) || IsUnknown(database) || IsUnknown(server))
            return;
        uncertain |= HasUnknownStart && schema is null && database is null;
        if (server is not null)
        {
            Report("linked_server", string.Join('.', server, database, schema, name), line);
            return;
        }
        if (UnknownDatabase(database, line))
            return;
        IReadOnlyList<string> schemas = schema is not null ? [schema] : database is not null ? [] : _schemas;
        References.Add(new Reference(uncertain, _owner, kind, targets, database ?? _database, schemas, name, line));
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

    /// <summary>
    /// Whether `x.value('...', '...')` is probably a method of an xml column and not a function
    /// in the schema x. Methods only accept literals, and their first one is XQuery. After
    /// `alias.column` any text is accepted as such; after a single name it must look like it.
    /// </summary>
    private static bool IsMethod(Identifier name, IList<ScalarExpression> parameters, IList<Identifier> target) =>
        XmlMethods.TryGetValue(name.Value, out var count)
        && parameters.Count == count
        && parameters.All(p => p is StringLiteral)
        && target.Count > 0
        && !Same(target[^1].Value, DefaultSchema)
        && (target.Count > 1 || ((StringLiteral)parameters[0]).Value.IndexOfAny([.. "/.([@<$*:"]) >= 0);

    private static bool IsUnknown(string? name) => name?.Contains(Unknown, StringComparison.Ordinal) ?? false;

    private static bool IsTemporary(SchemaObjectName name) => name.BaseIdentifier.Value.StartsWith('#');

    private static string? Schema(SchemaObjectName name) => Text(name.SchemaIdentifier);

    /// <summary>`db..name` has an empty schema.</summary>
    private static string? Text(Identifier? identifier) =>
        string.IsNullOrEmpty(identifier?.Value) ? null : identifier.Value;

    /// <summary>A part counted from the end, starting at 1.</summary>
    private static string? Part(IList<Identifier> parts, int fromEnd) =>
        parts.Count >= fromEnd ? Text(parts[^fromEnd]) : null;

    private static string Join(SchemaObjectName name) => string.Join('.', name.Identifiers.Select(i => i.Value));

    private static bool Same(string? a, string? b) => string.Equals(a, b, StringComparison.OrdinalIgnoreCase);
}
