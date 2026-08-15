# XScanner SQL analysis

`ScriptDomSqlAnalyzer` parses both stored-procedure definitions and SQL command candidates into two independent outputs:

- `Dependency` records answer which object reads, writes, or calls another object.
- `SqlOperation` records preserve source order, branch path, explicit transaction scope, lock hints, location, and confidence.

The analyzer deliberately keeps temporary tables and table variables as non-permanent identities. Dynamic `EXEC` targets that cannot be represented by a procedure reference produce an `Unresolved` diagnostic and no guessed dependency.

`PotentialDeadlockAnalyzer` compares only write-like operations on SQL Server permanent tables inside the same explicit transaction path. Sharing tables is informational; `High` requires a reversed resource pair between two procedures.

## Known MVP boundaries

- Branches are represented as separate paths, not a complete control-flow graph.
- Dynamic SQL expressions are diagnosed but not evaluated here. A statically resolved string should be submitted as a separate SQL analysis request by the upstream resolver.
- Views need metadata-based object typing/resolution after parsing; an unqualified table reference is initially represented as a permanent table candidate.
- Source end positions are approximate when a fragment spans multiple lines; ScriptDom start positions remain exact.
