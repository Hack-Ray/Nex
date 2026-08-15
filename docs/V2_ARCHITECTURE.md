# XScanner MVP v2 Architecture

Status: SA baseline for `MVP UX Freeze v1.0`  
Date: 2026-08-15  
Scope: Productization phases 1-5; phases 6-7 are constrained by the same contracts.

## 1. Architectural outcome

XScanner v2 remains a CLI-first static-analysis product. Existing analyzers and the SQLite index are retained; v2 adds a coherent application/query layer, shared resolution semantics, progressive-disclosure result models, and renderers. An agent is a consumer of the CLI JSON contract and is not part of the analysis runtime.

The required processing boundary is:

```text
CLI parsing / root selection / exit-code mapping
                    |
                    v
Application command handlers and shared resolution
                    |
                    v
Read-only index/query ports <--- Storage adapter (SQLite)
                    |
                    v
Command result model
             /              \
            v                v
   Human renderer       JSON renderer
```

No renderer may read SQLite, run an analyzer, resolve an entity, or initiate a scan. It only renders a completed result model. No command handler may write human console wording into the domain result.

## 2. Current-state findings

The v1 implementation has reusable analyzers and normalized identities, but the UX layer is coupled:

- `Program.cs` combines argument parsing, automatic synchronization, command dispatch, rendering and exit-code decisions.
- `QueryService.cs` reads `IndexSnapshot`, performs command-specific name matching, graph traversal and human formatting in the same methods.
- `ObjectNameResolver` only supports suffix matches for SQL identities. It does not implement the frozen priority ladder, candidate ranking, fuzzy suggestions, or C# project/path semantics.
- `table`, `cs`, and `deadlock` have separate lookup behavior; `sp` is absent.
- `TextReporter` is not yet a general renderer boundary.
- Failure paths currently collapse to exit code 1; this conflicts with the frozen 0-8 contract.
- SQL metadata access is presently restricted to one catalog `SELECT`, which is the security baseline that must not regress.

## 3. Ownership and dependency direction

### 3.1 Project responsibilities

| Component | Owns | Must not own |
|---|---|---|
| `XScanner.Core` | Stable identities, analysis facts, resolution/result contracts, exit/status enums | Console, SQLite, SQL connection, filesystem traversal |
| `XScanner.Application` (recommended new project) | Command handlers, shared resolver orchestration, result construction, query/read ports | Human wording, JSON serialization settings, database writes |
| `XScanner.Storage` | SQLite implementation of read/index ports and scan persistence | Search ranking, console output, exit-code policy |
| `XScanner.CSharp` | C# extraction and evidence | CLI grammar and presentation |
| `XScanner.Sql` | SQL parsing and catalog-only metadata collection | Business DB mutation or stored procedure execution |
| `XScanner.Reporting` | Human and JSON renderers over result contracts | Index access, dependency traversal, entity resolution |
| `XScanner.Cli` | Grammar, root interaction, invocation, stdout/stderr and final exit-code mapping | Analyzer rules, bespoke resolver logic, graph construction |

If adding `XScanner.Application` is deferred, its types may temporarily live in `XScanner.Core`, but CLI and Reporting boundaries remain mandatory. Do not put application services in Reporting.

### 3.2 Allowed compile-time references

```text
Core                 (references none of the product projects)
Application -> Core
Storage     -> Core, Application ports
CSharp      -> Core
Sql         -> Core
Reporting   -> Core, Application result contracts
Cli         -> Application, Storage, CSharp, Sql, Reporting
```

Circular references are prohibited. Core/Application cannot reference CLI or Reporting.

### 3.3 Feature ownership

- Resolver owner: one application-level `ResolutionEngine`; entity adapters only produce searchable candidates and entity-specific normalized keys.
- Query owner: command handlers (`TableQueryHandler`, `StoredProcedureQueryHandler`, `CSharpQueryHandler`, `DeadlockQueryHandler`, `DiagnoseQueryHandler`).
- Presentation owner: `HumanRenderer` and `JsonRenderer` selected after handler completion.
- Exit-code owner: a single CLI `ExitCodeMapper`, driven by structured outcome status.
- Read-only owner: SQL metadata adapter plus an automated security gate that inspects all executable SQL command paths.

## 4. Required contracts

### 4.1 Query and identity

```csharp
public enum EntityType { Table, StoredProcedure, CSharpSource }

public sealed record EntityIdentity(
    EntityType Type,
    string CanonicalId,
    string DisplayName,
    string? QualifiedName,
    string? RelativePath,
    string? ProjectOrModule);

public sealed record QueryRequest(
    string Command,
    IReadOnlyList<string> Terms,
    bool Details,
    bool Json);
```

`CanonicalId` is stable and comparison-safe. SQL candidates derive it from provider/server/database/schema/name/type; C# candidates derive it from root-relative normalized path. Display names must never be used as identity keys.

### 4.2 Shared resolution

```csharp
public enum ResolutionStatus { Exact, Unique, Ambiguous, NotFound }
public enum MatchKind {
    FullyQualifiedIdentity,
    RelativePath,
    EntityName,
    Normalized,
    SuffixOrPath,
    FuzzySuggestion
}

public sealed record QueryCandidate(
    EntityIdentity Identity,
    MatchKind MatchKind,
    int Rank,
    string Refinement);

public sealed record QueryResolution(
    ResolutionStatus Status,
    EntityIdentity? Selected,
    IReadOnlyList<QueryCandidate> Candidates);
```

All `table`, `sp`, and `cs` commands must call the same `ResolutionEngine`. The engine evaluates frozen priorities in order and stops only when that priority produces a deterministic unique match. Fuzzy results are suggestions only and can never be selected automatically. Ambiguous resolution returns bounded, ranked candidates and does not run dependency expansion.

C# search adapters must support: project/module only; project/module plus file term; absolute file path; exact root-relative path. Token joining belongs to CLI grammar, not the resolver.

### 4.3 Result and evidence

```csharp
public enum CommandStatus {
    Success, NoMatch, Ambiguous, InvalidArguments,
    ConfigurationError, IndexError, DatabaseUnavailable,
    Partial, InternalError
}

public sealed record Evidence(
    string SourceId,
    string? Path,
    int? Line,
    string Reason,
    string Confidence);

public sealed record NextAction(string Label, IReadOnlyList<string> Arguments);

public sealed record CommandResult<T>(
    string Command,
    string Query,
    CommandStatus Status,
    T? Result,
    IReadOnlyList<Evidence> Evidence,
    IReadOnlyList<NextAction> NextActions,
    IReadOnlyList<DiagnosticItem> Diagnostics);
```

Entity payloads are command-specific typed records. They contain summary counts and grouped relationships. Evidence is present in the model but the human renderer emits it only for `--details`. Default payload construction must be bounded: summary lists have a defined maximum and total graph traversal is not performed solely for display.

`NextAction.Arguments` is structured so human output can quote safely and JSON consumers do not parse a command string.

### 4.4 Renderer boundary

```csharp
public interface IResultRenderer
{
    string Render<T>(CommandResult<T> result, RenderOptions options);
}
```

- Human default: Level 1 summary plus bounded primary relationships and executable `Next` actions.
- Human `--details`: Level 2 relationships and Level 3 grouped evidence.
- JSON: no headings, indentation art, ANSI, explanatory prose, or embedded human command lines.
- Both renderers receive the identical result object and may not alter status.
- JSON top level is frozen as `schemaVersion`, `status`, `command`, `query`, `result`; optional structured diagnostics/next actions may be additive.

### 4.5 Exit codes

One exhaustive mapping is required:

| Status | Code |
|---|---:|
| Success | 0 |
| NoMatch | 1 |
| Ambiguous | 2 |
| InvalidArguments | 3 |
| ConfigurationError | 4 |
| IndexError | 5 |
| DatabaseUnavailable | 6 |
| Partial | 7 |
| InternalError | 8 |

Human and JSON modes use this same mapper. Exceptions are translated once at the CLI boundary; handlers return expected failures as typed statuses, not exceptions. A golden test must cover every row.

### 4.6 Progressive disclosure invariants

Default `table`, `sp`, and `cs` output:

- resolves one entity before querying relationships;
- includes identity, aggregate counts, a bounded primary list and `Next` actions;
- never recursively prints an SP's complete downstream table/SP graph;
- never includes file/line evidence unless needed to disambiguate identity.

`--details` enables one additional relationship/evidence layer, grouped by relationship kind. It is not an unbounded graph dump. Ambiguous and not-found results never launch relationship/deadlock analysis.

### 4.6.1 Frozen human UX decisions

The Phase 1-5 UX review produced the following user-approved decisions. These override earlier examples where wording or limits differ:

- Human sections display at most 10 items by default, with an explicit remaining-item count when truncated.
- Table operation totals are labelled `讀取參考` and `寫入參考` (read/write references). They are reference occurrences, not unique procedure counts.
- Stored procedure callers are grouped separately as C# projects, C# files, and stored procedures. Counts and section membership must not mix these categories.
- C# human identity uses the repository-root-relative path. Canonical/machine identity remains stable and unambiguous.
- Default deadlock output includes the first conflicting inverted resource pair. Remaining pairs, both acquisition sequences, path/transaction, lock hints, and evidence remain available through `--details`.
- Diagnose maps `AttentionRequired` to `Partial` and exit code 7. Its default output includes top diagnostic causes and percentages, calculated against the total diagnostic count. It remains current-index-only.
- Every successful entity/dependency query shows `索引：目前最新` or `索引：已更新` according to its structured freshness result. Partial output shows the stale scope and last-known freshness instead of either success label.
- Human output language is Traditional Chinese (`zh-TW`). Command names, flags, JSON property names, JSON enum/status values, schema identifiers, and agent examples remain English.

Localization belongs only to the human renderer/resource layer. Application result keys and payloads must not contain localized labels. Percentage values use deterministic rounding and the renderer's zh-TW presentation; JSON retains numeric counts/ratios.

### 4.7 Read-only and test data contract

- `C:\Work\FB_Project\FB_EOS` has a zero-modification boundary for v2 work. Agents and test/tool execution must not create, modify, or delete any source, project, configuration, index, `.xscanner`, temporary, build, or generated artifact beneath that root. Read access is allowed; all outputs belong under `C:\SideProject`.
- `DSI_EOSDocPS`, `DSI_EOSUserManage`, and `DSI_IBS_ImgPS` may be queried in actual integration validation, but are strictly read-only. XScanner permits only catalog `SELECT`; no SP execution and no DDL/DML/CRUD, including writes performed indirectly through a callable object.
- `Test_DB` is the only database authorized for state-changing integration tests. CRUD plus fixture `ALTER` and `DROP` are allowed there, using isolated `XScanner_`-prefixed objects, explicit target validation, and deterministic cleanup/restoration.
- Unit and UX tests use in-memory/synthetic snapshots by default. DSI integration tests are optional, explicitly classified as read-only, and save all evidence outside FB_EOS.
- The metadata adapter accepts only a fixed internal catalog query; user text can never become executable metadata SQL.

## 5. Phase 1-5 implementation design

### Phase 1 — Query/result model and renderer boundary

Deliver:

1. Add typed contracts above and an index read port.
2. Move query computation out of `QueryService` into handlers/services.
3. Introduce separate human and JSON renderers.
4. Add the exhaustive exit-code mapper.
5. Preserve v1 analyzer/storage behavior with adapter tests.

Gate:

- No renderer references Storage or `IndexSnapshot`.
- No handler emits console-ready text.
- Existing 46 tests pass.
- Contract/mapper tests pass.

### Phase 2 — Shared smart resolver

Deliver:

1. Build searchable candidate catalogs for SQL and C# entities.
2. Implement the six frozen priorities and deterministic ranking/tie behavior.
3. Route `table`, `sp`, and `cs` through the same engine.
4. Implement bounded ambiguity and refinement suggestions.
5. Accept multi-token `cs <project> <file>` grammar.

Gate:

- Same-name cross-database objects are ambiguous unless qualified.
- `cs EOSC01120`, `cs EOSC01120 StartForm`, absolute path and relative path have acceptance coverage.
- Fuzzy suggestions never become successful resolution.
- Ambiguity performs no graph expansion and maps to exit 2.

### Phase 3 — Human UX and formal `sp`

Deliver:

1. Typed summary payloads for table, SP and C#.
2. Formal `sp` command with reads/writes/calls/callers.
3. Level 1 defaults, grouped `--details`, evidence and structured Next actions.
4. Snapshot/golden tests for concise output and maximum-list behavior.

Gate:

- Default output remains bounded on the full FB_EOS index.
- `cs` does not print each called SP's downstream graph.
- `table` leads with consumers; `sp` groups operations; all successful human results show Next actions.
- Human wording changes cannot affect JSON/result tests.

Stop after Phase 3 for the required FB_EOS real-index UX review before proceeding to later high-risk work. Actual DSI catalog queries are authorized for this read-only review, but their index/evidence output must be written under SideProject and never beneath FB_EOS.

### Phase 4 — Deadlock analyzer v1

Deliver:

1. Normalize operations into transaction/path-specific acquisition sequences.
2. Construct pairwise resource order and compare across SP paths.
3. Mark HIGH only for reversed order; separately report shared writes.
4. Preserve UPDLOCK/HOLDLOCK evidence; exclude ordinary SELECT and temp objects from HIGH evidence.
5. Model IF/ELSE and TRY/CATCH as distinct paths; add `--shared`, `--details`, JSON-ready payload.

Gate:

- Reversed-order, same-order, shared-only, branch, TRY/CATCH, pairwise inversion, temp-object and lock-hint tests pass.
- Results say `Potential Deadlock Analysis`; no runtime-detection claim.
- Existing v1 deadlock tests do not regress.

### Phase 5 — Diagnose/quality model

Deliver:

1. Define diagnostic category, severity, source and reason.
2. Map unresolved items at least to Dynamic SQL, Unknown identifier, External dependency, Unsupported syntax, Missing definition and Ambiguous database.
3. Make Partial a first-class command status with exit 7.
4. Provide concise health summary and grouped details.

Gate:

- Every unresolved diagnostic has a category or an explicit `Other` fallback measured separately.
- Default diagnose is aggregated and bounded; details are grouped and evidence-bearing.
- Partial status is identical between human and JSON paths.

## 6. Phase 6-7 constraints

Phase 6 freezes JSON schema `1.0` only after result payloads stabilize. Golden files must cover success, ambiguity, no match, partial, deadlock high/none and diagnose. `README_FOR_AGENT.md` must direct agents to JSON and document all statuses.

Phase 6 design gate:

- Add a dedicated JSON DTO/renderer; do not serialize `AnalysisResult` or localized human sections directly as the public contract.
- The mandatory envelope is `schemaVersion`, `status`, `command`, `query`, and `result`. Status values and property names are invariant English tokens.
- `result` contains typed command payloads. Resolution candidates, structured refinement arguments, evidence, diagnostics, Next action argument arrays, and freshness/stale metadata remain structured values rather than rendered command strings.
- JSON percentages are numeric ratios/counts, never localized percent strings. Paths and canonical IDs are explicit fields.
- `--json` produces exactly one JSON document on stdout for success and expected failures; it emits no headings, zh-TW prose, ANSI, progress messages, or scan logs. Human and JSON modes share the same frozen exit code.
- Serializer settings, property naming, enum tokens, null/empty behavior, ordering assumptions, and schema compatibility policy are explicit and covered by golden/schema tests.
- Same-major changes are additive only. Removing/renaming a property or changing its type requires a new major `schemaVersion`.
- `README_FOR_AGENT.md` documents grammar, resolution priority, ambiguity/no-match/partial behavior, freshness semantics, exit codes, deadlock HIGH definition, read-only guarantees, root behavior, and English `--json` examples.

Phase 7 publishes `win-x64` self-contained, supplies a user-level install/uninstall mechanism and PATH registration, and validates from a new shell without a preinstalled .NET runtime. Distribution code must not weaken root or read-only behavior.

Phase 7 design gate:

- Publish produces a native `xscanner.exe` app host plus all required dependencies using Release, `win-x64`, and self-contained runtime. `UseAppHost=false` is incompatible with the frozen direct-command UX and must be overridden or removed for the distribution publish.
- Install to a fixed user-owned directory such as `%LOCALAPPDATA%\Programs\XScanner`; never require elevation and never install/replace a machine-wide .NET runtime.
- PATH mutation is user-level only, idempotent and case-insensitive. Preserve unrelated PATH entries. Validation occurs in a genuinely new PowerShell process.
- Installation uses a staged directory and atomic/rollback-safe replacement. Upgrade never leaves a partially copied executable set.
- Uninstall removes only installer-owned binaries and the exact PATH entry. Repository `.xscanner` state and DPAPI credentials are retained unless the user explicitly requests their separate removal.
- Distribution includes version metadata, install/upgrade/uninstall instructions, artifact checksum, and a manifest of owned files.
- Clean-machine acceptance starts without .NET/XScanner, installs without admin, opens a new shell, runs `xscanner --version`, initializes a disposable SideProject fixture, and proves uninstall restores the user PATH without affecting global .NET or unrelated applications.
- Publish/install tests and all temporary output remain under SideProject/XScannerTests; they never write FB_EOS or connect to DSI except through separately authorized catalog-read validation.

## 7. Root detection design

Root discovery is an infrastructure service called before command execution:

1. Walk from current directory to filesystem root.
2. The nearest valid `.xscanner/config.json` wins for non-init commands.
3. For init, score ancestors using `.xscanner`, `.git`, `.sln`, and `Directory.Build.*` signals.
4. If probable parent differs from current directory, return a structured choice (parent/current), defaulting to parent only after interactive confirmation.
5. Non-interactive/JSON invocation cannot prompt; it must require an explicit root selection option when ambiguous.
6. Never silently create nested state when a valid ancestor `.xscanner` exists.

Root detection returns data; CLI owns prompting. This keeps it testable without touching FB_EOS.

## 7.1 Query-time scoped freshness (user override)

The earlier offline-query recommendation is superseded for entity/dependency queries: `cs`, `table`, `sp`, and `deadlock` must first reconcile the scope needed to answer the query with current source/metadata state. This is an incremental, scoped refresh and is never equivalent to `scan --full`.

`diagnose` is a frozen exception by explicit user decision. It reads only the current index and never invokes freshness, scans files, connects to a database, or modifies the index. It reports the health and limitations of the snapshot that already exists, including its recorded age/freshness where available.

The application owns this port:

```csharp
public enum FreshnessScopeKind
{
    CSharpFile,
    CSharpModule,
    SqlDatabase,
    SqlObjectNeighborhood
}

public sealed record FreshnessScope(
    FreshnessScopeKind Kind,
    string CanonicalScope,
    IReadOnlyList<string> Hints);

public sealed record FreshnessRequest(
    string Command,
    IReadOnlyList<FreshnessScope> Scopes,
    bool AllowStoredSnapshotFallback = true);

public enum FreshnessStatus
{
    Current,
    Partial,
    DatabaseUnavailable,
    ConfigurationError,
    IndexError
}

public sealed record FreshnessResult(
    FreshnessStatus Status,
    IReadOnlyList<FreshnessScopeResult> Scopes,
    IReadOnlyList<DiagnosticItem> Diagnostics);

public interface IScopedFreshnessService
{
    Task<FreshnessResult> EnsureFreshAsync(
        FreshnessRequest request,
        CancellationToken cancellationToken = default);
}
```

`FreshnessScopeResult` must record requested scope, refreshed/unchanged/deleted counts, last successful refresh time, whether a stored snapshot was used, and a structured failure reason. These facts flow into the command result; they are not renderer prose.

### Required flow

```text
Parse command and root
        |
        v
Cheap candidate discovery / preliminary resolution
        |
        v
Derive minimum freshness scopes
        |
        v
IScopedFreshnessService.EnsureFreshAsync
        |
        v
Rebuild candidate catalog from refreshed index and resolve again
        |
        v
Run analysis only for Exact/Unique
        |
        v
Typed result -> renderer -> frozen exit code
```

Resolution must run again after refresh because added, renamed, or deleted sources can change a Unique result into Ambiguous/NotFound and vice versa. Preliminary resolution cannot authorize final analysis.

### Command-specific behavior

| Command | Minimum refreshed scope | Explicit exclusions |
|---|---|---|
| `cs <absolute/relative file>` | The resolved file fingerprint and analysis; then targeted metadata for newly observed SQL identities | No sibling module/root semantic scan |
| `cs <module> [file]` | Cheap file inventory for that module, then fingerprints/analysis only for candidate or uniquely resolved files; targeted SQL metadata for their referenced identities | Ambiguous candidates are inventoried but not semantically analyzed |
| `table <query>` | Candidate SQL database(s), incremental SQL object metadata/changed definitions needed to identify table consumers, plus incremental C# change detection in the configured source scope used for caller counts | No rebuild of unchanged SQL/C# analyses; no unrelated database |
| `sp <query>` | Candidate SQL database(s), the SP plus changed caller/callee definitions needed for reads/writes/calls/callers, plus incremental C# change detection in configured caller scope | No unrelated database and no downstream recursive graph expansion |
| `deadlock <query>` | Candidate SQL database(s), requested SP and changed SP operation sequences in that database needed for pairwise comparison | No C# refresh; no unrelated database; no runtime tracing |
| `diagnose` | No freshness scope. Read the current index snapshot only | No filesystem scan, DB connection, analyzer invocation, or index write |

For `table`/`sp`, correctness of “used/called by” requires detecting newly changed callers, not merely refreshing the named object. A lightweight inventory/fingerprint pass over the configured caller scope is allowed; semantic analysis runs only for Added/Modified items, and Deleted items are removed transactionally. This distinction must be visible in telemetry/tests: `Discovered` is not `Analyzed`.

SQL freshness must remain catalog-only. The implementation may use parameterized catalog queries for candidate discovery and object definitions, or a lightweight catalog fingerprint inventory followed by definition reads only for Added/Modified objects. It must never execute a stored procedure or interpolate query text into executable SQL.

### Avoiding whole-root scans

- Query handlers cannot call `ScanCSharpAsync(root, full: true)`, `scan --full`, index clear/rebuild, or an equivalent API.
- Scope derivation happens before semantic analysis. An exact C# file never expands to the repository root.
- Module queries enumerate only that module subtree after canonical path containment validation.
- SQL queries restrict metadata work to candidate/configured database scope; a qualified database query cannot refresh unrelated databases.
- Fingerprint inventories compare persisted length/mtime/hash policy first and analyze only Added/Modified files. Deleted entries are reconciled only inside the requested scope.
- Ambiguous queries stop after refreshed candidate discovery; they do not perform dependency/deadlock expansion.
- The service must expose per-scope `Discovered`, `Analyzed`, `Unchanged`, and `Deleted` counters. Acceptance tests assert that out-of-scope fixtures remain untouched and unanalyzed.
- Concurrent queries for the same canonical scope use a single-flight lock; index updates remain transactional. Cancellation cannot leave a half-refreshed scope marked Current.

### Safety contract

- FB_EOS is zero-modification for this work, including `.xscanner` and every tool/build/generated artifact. Freshness may read FB_EOS sources, but its state and evidence must be redirected to an approved SideProject workspace/index.
- The three DSI databases may receive actual parameterized/fixed catalog `SELECT` queries. Freshness never invokes business SPs and never sends DML/DDL; a connection used for DSI validation must not expose a mutation API to the application service.
- State-changing fixtures are limited to `Test_DB`. CRUD, `ALTER`, and `DROP` are permitted only after validating the exact database name and XScanner fixture target; cleanup/restoration remains mandatory.
- The freshness service receives read and index-write ports separately. It cannot obtain a general business SQL executor.
- Every freshness result records database and filesystem scopes so a security test can prove no scope expansion occurred.

### Failure and exit semantics

| Freshness outcome | Query behavior | Exit |
|---|---|---:|
| Current | Execute query against refreshed index | Result-dependent, normally 0/1/2 |
| ConfigurationError | Do not analyze with an unknown scope | 4 |
| IndexError | Do not claim freshness or success | 5 |
| DatabaseUnavailable and no usable prior snapshot | SQL-dependent command stops | 6 |
| One or more scopes failed, but a prior indexed snapshot is usable | Return clearly marked Partial with stale scopes/timestamps | 7 |
| C# refresh fails for part of a table/SP caller scope | Return Partial; counts cannot be represented as complete | 7 |
| Unexpected uncategorized exception | CLI boundary returns InternalError | 8 |

A stale snapshot can never yield `Success`. `--json` exposes scope freshness, stale timestamps and diagnostics structurally and uses the same exit. `NoMatch` is returned only after every required scope is Current; otherwise an apparent absence is Partial or DatabaseUnavailable, because absence cannot be proven.

### Freshness acceptance gates

- A changed requested C# file is reflected by the immediately following `cs` query without analyzing sibling files.
- A newly added same-name file changes final resolution to Ambiguous after query-time refresh.
- Table/SP caller counts include Added/Modified callers and exclude Deleted callers while unchanged sources are not reparsed.
- A qualified SQL object refresh contacts only its database.
- Deadlock refresh performs zero C# analysis.
- Diagnose leaves filesystem, databases, and index byte-for-byte untouched and reports only current indexed health; tests use spies/fakes to prove zero freshness, scanner, connection, and write calls.
- DB outage with prior data returns Partial/7 and identifies stale scope; without prior data returns DatabaseUnavailable/6.
- No-match is prohibited when a required scope failed freshness.
- Actual DSI integration evidence contains catalog reads only; static and runtime command audit finds no business SP execution, DML, DDL, or indirect mutation path against DSI databases.

## 8. SA conformance checklist for every development change

- Does the command use the shared resolver rather than `EndsWith`/bespoke matching?
- For `cs`/`table`/`sp`/`deadlock`, did the command run scoped incremental freshness and resolve again afterward?
- For `diagnose`, can tests prove zero scan, source enumeration, DB connection, freshness invocation, and index mutation?
- Can counters prove that no out-of-scope source/database was analyzed?
- Does analysis produce a typed result before rendering?
- Can human wording change without changing JSON or query logic?
- Is default output bounded and non-recursive?
- Are details grouped and evidence traceable?
- Is the status mapped through the single frozen exit-code table?
- Does an ambiguous/not-found query avoid expensive analysis?
- Is SQL access still the fixed catalog SELECT only?
- Do tests use Test_DB exclusively for CRUD and avoid all FB_EOS/DSI writes?
- Are v1 acceptance tests and new phase gates green?

## 9. Principal risks and mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| Parallel agents edit CLI/query hotspots | Conflicts or duplicated semantics | Assign file ownership; integrate contracts before handlers/renderers |
| Existing `QueryService` is used as the v2 API | Human strings leak into JSON and exit behavior | Treat as a migration adapter only; no new feature logic there |
| Resolver ranking guesses a fuzzy result | Wrong entity analysis | Fuzzy is suggestion-only; ties are Ambiguous |
| Automatic query-time DB synchronization touches DSI unexpectedly | Violates operator expectation/read-only test boundary | Separate scan from query orchestration or make refresh explicit/configured; catalog SELECT remains only allowed DB command |
| Details becomes an unbounded graph dump | UX/performance regression | Depth/list budgets in result builders, with truncation metadata and Next actions |
| Partial analysis is confused with success | Agent makes unsafe inference | First-class Partial status, exit 7, structured diagnostics |
| JSON is frozen before domain payloads stabilize | Breaking schema churn | Freeze only in Phase 6; golden schemas and additive-change policy |
| Real-index validation writes under FB_EOS | Violates explicit zero-modification constraint | Use the existing index read-only or a copied/redirected index under SideProject; do not create any FB_EOS tool artifact |
| DB tests accidentally target DSI profiles | Production mutation risk | Reject every mutating fixture command unless database exactly equals `Test_DB` and target is an approved XScanner fixture; separate read-only DSI and mutable Test_DB routing/credentials |
| Self-contained installation mutates machine scope | Admin/runtime interference | User-level directory and PATH only; no global .NET changes |

## 10. Acceptance trace

- Phase 1 supports AC-30-34 and establishes AC-38/39 safety.
- Phase 2 supports AC-08-14 and AC-33.
- Phase 3 supports AC-15-20.
- Root service supports AC-05-07 and should be integrated after Phase 3 UX contracts stabilize.
- Phase 4 supports AC-21-28.
- Phase 5 supports AC-29 and AC-34.
- Phase 6 completes AC-30-35.
- Phase 7 completes AC-01-04 and AC-40.
- SQL security gates AC-36/37 apply to every phase, not only release validation.

The release remains incomplete if any AC-01 through AC-40 fails.
