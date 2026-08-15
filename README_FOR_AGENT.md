# XScanner Agent Contract

Contract version: JSON schema `1.0`.

Agents MUST use `--json`. Human console wording is localized and is not a parsing contract.

## Command grammar

```text
xscanner table <query> [--details] [--json]
xscanner sp <query> [--details] [--json]
xscanner cs <query...> [--details] [--json]
xscanner deadlock <query> [--shared] [--details] [--json]
xscanner diagnose [--details] [--json]
```

C# queries accept a module plus file, for example `cs EOSC01120 StartForm`. Fully-qualified SQL identities and full C# paths are deterministic forms.

## Smart search

Resolution order is exact fully-qualified identity, exact path, exact name, unique normalized match, unique suffix/path match, then fuzzy suggestions. XScanner never resolves a fuzzy suggestion automatically. Multiple matches produce `ambiguous`; use each candidate's `refinement.terms` to refine safely.

## JSON 1.0

Every response has exactly these top-level fields:

```json
{
  "schemaVersion": "1.0",
  "status": "success",
  "command": "sp",
  "query": "dbo.SP_A",
  "result": {}
}
```

`result` freezes these fields for schema 1.0: `exitCode`, `partial`, `subject`, `facts`, `sections`, `evidence`, `nextActions`, `resolution`, `diagnostics`, `payload`, `freshness`. Entity identities expose `canonicalId`; use it instead of display names.

The serializer omits properties whose value is `null`; consumers MUST treat an omitted nullable property as "not available" and MUST NOT distinguish it from an explicit JSON null. Collections that are known and empty are emitted as `[]`. `freshness`, when present, contains stable tokens for `status` and `scopeKind`, counters, `scopeValue`, `stale`, and UTC observation timestamp. `stale: true` means the returned result used a previous snapshot.

Table/SP/C# data is represented by typed facts, grouped sections, evidence, and actions. Deadlock payload contains `highRisk`, `sharedWrite`, both acquisition sequences, path/transaction, operations, lock hints, evidence, and inverted pairs. Diagnose payload contains health and categorized counts.

Within schema major version `1`, fields will not be removed, renamed, or change meaning. Additive fields may be introduced.

## Status and exit codes

| Code | Status |
|---:|---|
| 0 | success |
| 1 | noMatch |
| 2 | ambiguous |
| 3 | invalidArguments |
| 4 | configurationError |
| 5 | scanIndexError |
| 6 | databaseUnavailable |
| 7 | partial |
| 8 | internalError |

JSON and human modes use identical exit semantics. `partial=true` means useful results may be stale or incomplete; inspect `diagnostics` and `evidence`. Do not silently treat partial as complete.

## Deadlock semantics

`HIGH` means and only means reversed resource acquisition order between two analyzed procedure paths. A shared write resource without inversion is reported separately and is not HIGH. Branch, transaction, temporary-object and persisted lock-hint semantics are retained from indexed operations. This is potential static analysis, not runtime deadlock detection.

## Freshness and root behavior

Queries use entity-scoped refresh. Ambiguous candidates are refreshed only in their candidate scopes. A miss uses typed discovery before returning `noMatch`. `diagnose` never triggers refresh. XScanner searches upward for the nearest valid `.xscanner`; it must not silently create nested state when a parent configuration exists.

## Read-only guarantee

SQL Server access is catalog `SELECT` only. XScanner must never execute stored procedures, DML, MERGE, or DDL against analyzed databases. Use a minimum-permission read-only account. Index and configuration files are tool-owned state under `.xscanner`; credentials are stored separately using Windows DPAPI.

## Examples

```powershell
xscanner table DSI_EOSDocPS.dbo.AccActual --json
xscanner sp SP_InsertToAccActual --json
xscanner cs EOSC01120 StartForm --json
xscanner deadlock SP_InsertToAccActual --details --json
xscanner diagnose --json
```
