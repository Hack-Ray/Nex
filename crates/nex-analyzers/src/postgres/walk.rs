//! What one statement defines, reads, writes and executes, from its syntax tree.

use super::lex::{self, Kind, Lines, Place, Token};
use super::script::{feed, feed_raw, part, relative, shifted, Style, VARIABLE};
use super::session::{Flow, Session};
use super::{is_builtin, plpgsql};
use nex_core::analysis::{Analysis, Arguments, Definition, Finding, Overload, Reference};
use nex_core::fingerprint::of_bytes;
use pg_query::protobuf::{
    a_const, AlterPublicationAction, AlterTableStmt, AlterTableType, CoercionForm, CommonTableExpr,
    CreateFunctionStmt, CreateStmt, CreateTableAsStmt, CreateTrigStmt, DefElem, DefineStmt,
    DiscardMode, DropStmt, FuncCall, FunctionParameter, FunctionParameterMode, IntoClause,
    JsonBehavior, JsonTablePathSpec, JsonValueExpr, ObjectType, ObjectWithArgs, OnCommitAction,
    PartitionBoundSpec, PublicationObjSpec, RangeVar, SelectStmt, TransactionStmt,
    TransactionStmtKind, TypeName, VariableSetKind, VariableSetStmt, WindowDef, WithClause,
};
use pg_query::{Node, NodeEnum, ParserOptions};
use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};

const TABLES: &[&str] = &["table", "view"];
const FUNCTIONS: &[&str] = &["function", "aggregate"];
const PROCEDURES: &[&str] = &["procedure"];

/// Statements with more tokens are not parsed. Each takes 0.6 to 2.4 KB while they are.
const MOST_TOKENS: usize = 1_000_000;

/// Which schemas an unqualified name can be in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Path {
    /// Nothing sets it, so it is probably `"$user", public`.
    #[default]
    Default,
    Schemas(Vec<String>),
    /// Something sets it to a value that is not known.
    Unknown,
    /// The first one if `SET LOCAL` still counts, or else the second one.
    Either(Box<[Path; 2]>),
}

impl Path {
    /// From the values of `SET search_path` or `set_config`.
    fn new(schemas: &[String]) -> Self {
        if schemas.iter().any(|s| s.contains(VARIABLE)) {
            return Self::Unknown;
        }
        let all = schemas.iter().filter(|s| !is_system(s) && !s.is_empty());
        let all: Vec<_> = all.cloned().collect();
        match all.as_slice() {
            [user, public] if user == "$user" && public == "public" => Self::Default,
            all if all.iter().any(|s| s == "$user") => Self::Unknown,
            all => Self::Schemas(all.to_vec()),
        }
    }

    /// `set_config` takes the list as one text.
    fn parse(text: &str) -> Self {
        let Ok(tokens) = lex::tokens(text) else {
            return Self::Unknown;
        };
        let names = tokens.iter().filter(|t| !t.is(text, ","));
        let name = |t: &Token| match t.kind {
            Kind::Word => nex_core::fold_postgresql(t.of(text), false),
            _ => t.of(text).trim_matches(['"', '\'']).replace("\"\"", "\""),
        };
        Self::new(&names.map(name).collect::<Vec<_>>())
    }

    /// This one, but maybe the other one.
    pub fn or(self, other: &Self) -> Self {
        let public = |path: &Self| match path {
            Self::Schemas(all) => all.as_slice() == ["public"],
            path => *path == Self::Default,
        };
        match self {
            path if path == *other || (public(&path) && public(other)) => path,
            Self::Either(_) => self,
            path => Self::Either(Box::new([path, other.clone()])),
        }
    }

    fn readings(&self) -> (&Self, Option<&Self>) {
        match self {
            Self::Either(both) => (&both[0], Some(&both[1])),
            path => (path, None),
        }
    }

    fn schemas(&self) -> Vec<String> {
        match self {
            Self::Schemas(all) => all.clone(),
            _ => Vec::new(),
        }
    }
}

fn is_system(schema: &str) -> bool {
    matches!(schema, "pg_catalog" | "information_schema" | "pg_toast")
        || schema.starts_with("pg_temp")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Name {
    database: Option<String>,
    schema: Option<String>,
    name: String,
}

impl Name {
    fn of(nodes: &[Node]) -> Option<Self> {
        let parts: Vec<_> = nodes.iter().filter_map(text).collect();
        let (name, rest) = parts.split_last()?;
        let mut rest = rest.iter().rev().map(|s| s.to_string());
        Some(Self {
            name: name.to_string(),
            schema: rest.next(),
            database: rest.next(),
        })
    }

    fn table(table: &RangeVar) -> Self {
        let given = |s: &String| Some(s.clone()).filter(|s| !s.is_empty());
        Self {
            database: given(&table.catalogname),
            schema: given(&table.schemaname),
            name: table.relname.clone(),
        }
    }

    fn is_variable(&self) -> bool {
        let parts = [&self.database, &self.schema].into_iter().flatten();
        parts.chain([&self.name]).any(|p| p.contains(VARIABLE))
    }
}

fn text(node: &Node) -> Option<&str> {
    match node.node.as_ref()? {
        NodeEnum::String(s) => Some(&s.sval),
        NodeEnum::AConst(c) => match c.val.as_ref()? {
            a_const::Val::Sval(s) => Some(&s.sval),
            _ => None,
        },
        NodeEnum::TypeCast(cast) => text(cast.arg.as_deref()?),
        _ => None,
    }
}

fn elements(nodes: &[Node]) -> impl Iterator<Item = &DefElem> {
    nodes.iter().filter_map(|n| match n.node.as_ref()? {
        NodeEnum::DefElem(e) => Some(&**e),
        _ => None,
    })
}

/// Why PostgreSQL does not parse a text. Its messages quote the text, so they stay here.
enum Failure {
    Syntax { at_end: bool },
    Limit,
}

fn parse(sql: &str, mode: ParserOptions) -> Result<Vec<Node>, Failure> {
    // The C code redirects the error output of the whole process while it runs.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    match pg_query::parse(sql, mode) {
        Ok(result) => {
            let statements = result.protobuf.stmts.into_iter();
            Ok(statements.filter_map(|s| s.stmt.map(|n| *n)).collect())
        }
        Err(pg_query::Error::Parse(message)) => {
            let limits = ["memory exhausted", "stack depth limit", "nested too deeply"];
            match limits.iter().any(|limit| message.contains(limit)) {
                true => Err(Failure::Limit),
                false => Err(Failure::Syntax {
                    at_end: message.contains("at end of input"),
                }),
            }
        }
        Err(_) => Err(Failure::Syntax { at_end: false }),
    }
}

/// What a body changes and what ends with it.
pub struct Saved {
    owner: Option<usize>,
    in_body: bool,
    expressions: Vec<String>,
    session: Session,
}

pub struct Walker<'a> {
    lines: &'a Lines,
    /// Where the text of the current statement is in the file.
    pub place: Rc<Place>,
    /// The tokens and the parsed text of the current statement.
    tokens: Rc<Vec<Token>>,
    sql: Rc<str>,
    /// The string constant in it that is code itself.
    body: Option<usize>,
    /// Texts around the current one. Only those of the file count as surroundings.
    depth: usize,
    found: Analysis,
    /// References to names without a schema, by index.
    bare: HashSet<usize>,
    owner: Option<usize>,
    in_body: bool,
    /// The search_path and temporary tables, which hide others with the same name.
    pub flow: Flow,
    /// References of `DROP TABLE IF EXISTS`, by the name of the table.
    dropped: HashMap<String, usize>,
    /// Common table expressions that the current query sees.
    expressions: Vec<String>,
    prepared: HashSet<String>,
    /// Functions of triggers and the names under which these pass changed rows.
    transitions: Vec<(Name, Vec<String>)>,
    /// What `\connect` selected. The inner `None` is unknown.
    database: Option<Option<String>>,
    /// `CREATE SCHEMA sales CREATE TABLE orders (...)`
    new_schema: Option<String>,
    surroundings: Vec<u8>,
}

impl<'a> Walker<'a> {
    pub fn new(lines: &'a Lines) -> Self {
        Self {
            lines,
            place: Rc::default(),
            tokens: Rc::default(),
            sql: "".into(),
            body: None,
            depth: 0,
            found: Analysis::default(),
            bare: HashSet::new(),
            owner: None,
            in_body: false,
            flow: Flow::default(),
            dropped: HashMap::new(),
            expressions: Vec::new(),
            prepared: HashSet::new(),
            transitions: Vec::new(),
            database: None,
            new_schema: None,
            surroundings: Vec::new(),
        }
    }

    pub fn finish(mut self) -> Analysis {
        self.forget_transitions();
        self.found.surroundings = Some(of_bytes(&self.surroundings));
        self.found
    }

    /// `REFERENCING NEW TABLE AS added` gives the function of the trigger a table that is
    /// none. The function comes first in the script.
    fn forget_transitions(&mut self) {
        let mut hidden = HashSet::new();
        for (function, tables) in &self.transitions {
            for (index, d) in self.found.definitions.iter().enumerate() {
                let same = d.kind == "function"
                    && d.name == function.name
                    && function
                        .schema
                        .as_ref()
                        .is_none_or(|s| d.schema.as_deref().unwrap_or("public") == s);
                if same {
                    hidden.extend(tables.iter().map(|t| (index, t.clone())));
                }
            }
        }
        if hidden.is_empty() {
            return;
        }
        let bare = &self.bare;
        let mut index = 0;
        self.found.references.retain(|r| {
            index += 1;
            let key = r.from.map(|from| (from, r.name.clone()));
            !(bare.contains(&(index - 1)) && key.is_some_and(|key| hidden.contains(&key)))
        });
    }

    pub fn line(&self, offset: usize) -> u32 {
        self.lines.of(self.place.at(offset))
    }

    fn line_of(&self, location: i32) -> u32 {
        self.line(usize::try_from(location).unwrap_or(0))
    }

    pub fn report(&mut self, code: &str, detail: impl Into<String>, line: u32) {
        self.found.findings.push(Finding {
            from: self.owner,
            code: code.into(),
            detail: detail.into(),
            line,
        });
    }

    pub fn connect(&mut self, database: Option<String>) {
        self.database = Some(database);
    }

    /// Text that is no statement but can change what the file means.
    pub fn outside_raw(&mut self, text: &str) {
        if self.depth == 0 {
            feed_raw(&mut self.surroundings, text);
        }
    }

    /// `text` has the tokens; `sql` is what the parser gets for them.
    pub fn statement(&mut self, text: &str, tokens: &[Token], sql: &str) {
        let Some(start) = tokens.first().map(|t| t.start) else {
            return;
        };
        let first = self.found.definitions.len();
        let body = self.piece(sql, relative(tokens, start), start, ParserOptions::DEFAULT);
        let body = body.map(|at| at + start);
        let new = &mut self.found.definitions[first..];
        if new.iter().any(|d| d.content.is_none()) {
            let mut code = Vec::new();
            feed(&mut code, text, tokens, body);
            let hash = of_bytes(&code);
            for d in new.iter_mut().filter(|d| d.content.is_none()) {
                d.content = Some(hash.clone());
            }
        } else if self.depth == 0 {
            feed(&mut self.surroundings, text, tokens, body);
        }
    }

    /// Parse and walk one statement or expression that starts at `start` in the current
    /// text. Return where in it a string constant is code.
    pub fn piece(
        &mut self,
        sql: &str,
        tokens: Vec<Token>,
        start: usize,
        mode: ParserOptions,
    ) -> Option<usize> {
        let place = part(&self.place, start);
        let outer = (
            std::mem::replace(&mut self.place, place),
            std::mem::replace(&mut self.tokens, Rc::new(tokens)),
            std::mem::replace(&mut self.sql, sql.into()),
            self.body.take(),
        );
        let before = (
            self.found.definitions.len(),
            self.found.references.len(),
            self.found.findings.len(),
        );
        let state = self.save();
        let (depth, new_schema) = (self.depth, self.new_schema.clone());
        let place = self.place.clone();
        // Rows that were taken out of the text cost nothing.
        let is_large = self.tokens.len() > MOST_TOKENS && {
            let left = |t: &&Token| sql.as_bytes().get(t.start) != Some(&b' ');
            self.tokens.iter().filter(left).count() > MOST_TOKENS
        };
        let parsed = || match is_large {
            true => Err(Failure::Limit),
            false => parse(sql, mode),
        };
        let done = catch_unwind(AssertUnwindSafe(|| match parsed() {
            Ok(nodes) => nodes.iter().for_each(|node| self.utility(node)),
            Err(Failure::Limit) => {
                let detail = "the statement is too large or nested too deeply";
                self.report("analysis_failed", detail, self.line(0));
            }
            Err(Failure::Syntax { at_end }) => {
                let line = self.line(self.mistake(sql, mode, at_end));
                let detail = "syntax error; this statement is not analyzed";
                self.report("parse_error", detail, line);
            }
        }));
        if done.is_err() {
            // A defect that one statement triggers must not hide all others.
            self.found.definitions.truncate(before.0);
            self.found.references.truncate(before.1);
            self.found.findings.truncate(before.2);
            self.restore(state);
            (self.depth, self.new_schema, self.place) = (depth, new_schema, place);
            let detail = "the PostgreSQL analyzer cannot process this statement";
            self.report("analysis_failed", detail, self.line(0));
        }
        let body = self.body.take();
        (self.place, self.tokens, self.sql, self.body) = outer;
        body
    }

    /// Where a syntax error is. PostgreSQL tells it only in a message that quotes the text.
    /// Up to the wrong word the text only looks incomplete.
    fn mistake(&self, sql: &str, mode: ParserOptions, at_end: bool) -> usize {
        const MOST: usize = 1024 * 1024;
        let tokens = &self.tokens;
        if at_end || sql.len() > MOST {
            let known = if at_end { tokens.last() } else { None };
            return known.map_or(0, |t| t.start);
        }
        let fails = |count: &usize| {
            let end = tokens.get(count - 1).map_or(sql.len(), |t| t.end);
            let result = parse(sql.get(..end).unwrap_or(sql), mode);
            !matches!(result, Ok(_) | Err(Failure::Syntax { at_end: true }))
        };
        let (mut low, mut high) = (0, tokens.len());
        while high - low > 1 {
            let middle = low + (high - low) / 2;
            match fails(&middle) {
                true => high = middle,
                false => low = middle,
            }
        }
        tokens.get(high.saturating_sub(1)).map_or(0, |t| t.start)
    }

    fn save(&self) -> Saved {
        Saved {
            owner: self.owner,
            in_body: self.in_body,
            expressions: self.expressions.clone(),
            session: self.flow.session.clone(),
        }
    }

    fn restore(&mut self, saved: Saved) {
        self.owner = saved.owner;
        self.in_body = saved.in_body;
        self.expressions = saved.expressions;
        self.flow.session = saved.session;
    }

    // ---- Objects -----------------------------------------------------------------------

    fn define(
        &mut self,
        kind: &str,
        name: Name,
        line: u32,
        partial: bool,
        overload: Option<Overload>,
    ) -> Option<usize> {
        if self.is_unclear(&name, line) {
            return None;
        }
        let mut otherwise = None;
        let schema = match name.schema.or_else(|| self.new_schema.clone()) {
            Some(schema) => Some(schema),
            None => {
                let (path, other) = self.flow.session.path().readings();
                let schema = |path| self.schema_in(path, kind, &name.name, partial);
                let first = schema(path);
                let second = other.map_or_else(|| first.clone(), schema);
                let (Some(first), Some(second)) = (first, second) else {
                    let detail = format!("search_path does not tell the schema of {}", name.name);
                    self.report("unknown_schema", detail, line);
                    return None;
                };
                if first != second && partial {
                    otherwise = Some(second.into_iter().collect());
                } else if !matches!(kind, "trigger" | "rule")
                    && first.as_deref().unwrap_or("public") != second.as_deref().unwrap_or("public")
                {
                    // A trigger or rule belongs to its table. FIRES_ON checks both paths.
                    let detail = format!(
                        "{} is in another schema if no transaction is open, because SET LOCAL has no effect then",
                        name.name
                    );
                    self.report("unknown_schema", detail, line);
                }
                first
            }
        };
        self.found.definitions.push(Definition {
            from: self.owner.filter(|_| partial),
            kind: kind.into(),
            database: name.database.or_else(|| self.database.clone().flatten()),
            schema,
            otherwise,
            package: None,
            name: name.name,
            line,
            partial,
            content: None,
            overload,
        });
        Some(self.found.definitions.len() - 1)
    }

    /// Where a path leads to for an object that this file defines or changes, or `None` if
    /// nobody can know. No schema means the default one.
    fn schema_in(
        &self,
        path: &Path,
        kind: &str,
        name: &str,
        partial: bool,
    ) -> Option<Option<String>> {
        let Path::Schemas(all) = path else {
            return (*path == Path::Default).then_some(None);
        };
        if all.len() == 1 || !partial {
            return Some(all.first().cloned());
        }
        let mut known = self.found.definitions.iter();
        let known = known.find(|d| {
            let schema = d.schema.as_ref();
            !d.partial
                && d.kind == kind
                && d.name == name
                && schema.is_some_and(|s| all.contains(s))
        });
        Some(known.and_then(|d| d.schema.clone()))
    }

    /// A gap when nobody can know which object the name means.
    fn is_unclear(&mut self, name: &Name, line: u32) -> bool {
        if name.is_variable() {
            self.report("dynamic_sql", "the name is in a variable", line);
            return true;
        }
        let unknown = self.database == Some(None) && name.database.is_none();
        if unknown {
            let detail = format!("the database of {} is not known", name.name);
            self.report("unknown_database", detail, line);
        }
        unknown
    }

    fn refer(
        &mut self,
        kind: &str,
        targets: &[&str],
        name: Name,
        line: u32,
        uncertain: bool,
        arguments: Option<Arguments>,
    ) {
        if name.schema.as_deref().is_some_and(is_system) || self.is_unclear(&name, line) {
            return;
        }
        let (schemas, otherwise) = match name.schema {
            Some(schema) => (vec![schema], None),
            None => {
                self.bare.insert(self.found.references.len());
                // Elements of CREATE SCHEMA see the new schema first.
                let schemas = |path: &Path| {
                    let new = self.new_schema.iter().cloned();
                    match path.schemas() {
                        all if all.is_empty() && self.new_schema.is_some() => {
                            new.chain(["public".into()]).collect()
                        }
                        all => new.chain(all).collect::<Vec<_>>(),
                    }
                };
                let (path, other) = self.flow.session.path().readings();
                (schemas(path), other.map(schemas))
            }
        };
        let otherwise = otherwise.filter(|other| *other != schemas);
        self.found.references.push(Reference {
            uncertain,
            from: self.owner,
            kind: kind.into(),
            targets: targets.iter().map(|&t| t.into()).collect(),
            database: name.database.or_else(|| self.database.clone().flatten()),
            schemas,
            otherwise,
            name: name.name,
            line,
            arguments,
            ..Reference::default()
        });
    }

    /// Whether the name means a temporary table. `Some(false)` if nobody can know.
    fn hides(&self, name: &Name) -> Option<bool> {
        let session = &self.flow.session;
        let hidden = name.schema.is_none().then(|| session.hides(&name.name));
        hidden.flatten()
    }

    /// A loop starts again without temporary tables that hid others in its first round.
    pub fn starts_again(&mut self, line: u32) {
        for name in self.flow.uncovered() {
            let name = Name {
                name,
                ..Name::default()
            };
            self.refer("READS", TABLES, name, line, true, None);
        }
    }

    fn table(&mut self, kind: &str, table: &RangeVar) {
        let name = Name::table(table);
        let hidden = self.hides(&name);
        if hidden == Some(true) {
            return;
        }
        // Extensions add tables like that too, but mostly PostgreSQL has them.
        let system = name.schema.is_none() && name.name.starts_with("pg_");
        let uncertain = system || hidden.is_some();
        self.refer(
            kind,
            TABLES,
            name,
            self.line_of(table.location),
            uncertain,
            None,
        );
    }

    fn tables(&mut self, kind: &str, nodes: &[Node]) {
        for node in nodes {
            if let Some(NodeEnum::RangeVar(table)) = &node.node {
                self.table(kind, table);
            }
        }
    }

    fn call(&mut self, call: &FuncCall, targets: &[&str]) {
        let is_syntax = call.funcformat == CoercionForm::CoerceSqlSyntax as i32;
        if let Some(name) = Name::of(&call.funcname).filter(|_| !is_syntax) {
            let named = call.args.iter().filter_map(|n| match n.node.as_ref()? {
                NodeEnum::NamedArgExpr(a) => Some(a.name.clone()),
                _ => None,
            });
            let arguments = Arguments {
                count: call.args.len() as u32,
                names: named.collect(),
                variadic: call.func_variadic,
            };
            let builtin = name.schema.is_none() && is_builtin(&name.name);
            if name.name == "set_config" && name.schema.as_deref().is_none_or(is_system) {
                self.set_config(&call.args);
            }
            // WITHIN GROUP gives an aggregate more than its arguments.
            let arguments = (!call.agg_within_group).then_some(arguments);
            let line = self.line_of(call.location);
            self.refer("EXECUTES", targets, name, line, builtin, arguments);
        }
        self.all(&call.args);
        self.all(&call.agg_order);
        self.maybe(&call.agg_filter);
        self.window(&call.over);
    }

    // ---- Statements --------------------------------------------------------------------

    /// Statements that are no queries. README.md lists those that name objects but are
    /// not analyzed.
    fn utility(&mut self, node: &Node) {
        let Some(node) = &node.node else { return };
        let start = self.line(0);
        match node {
            NodeEnum::CreateStmt(s) => self.create_table(s),
            NodeEnum::CreateForeignTableStmt(s) => {
                s.base_stmt.iter().for_each(|s| self.create_table(s));
            }
            NodeEnum::CreateTableAsStmt(s) => self.create_table_as(s),
            NodeEnum::ViewStmt(s) => {
                let Some(view) = &s.view else { return };
                let outer = self.save();
                let is_temporary = view.relpersistence == "t";
                if !is_temporary {
                    self.owner = self.define_table("view", view).or(self.owner);
                }
                self.maybe(&s.query);
                self.restore(outer);
                if is_temporary {
                    self.hide(view, true, false);
                }
            }
            NodeEnum::CreateFunctionStmt(s) => self.function(s),
            NodeEnum::CreateTrigStmt(s) => self.trigger(s),
            NodeEnum::CreateEventTrigStmt(s) => {
                self.executes(Name::of(&s.funcname), Some(0), start);
            }
            NodeEnum::DefineStmt(s) => self.define_other(s),
            NodeEnum::CreateRangeStmt(s) => self.named_functions(&s.params),
            NodeEnum::AlterTypeStmt(s) => self.named_functions(&s.options),
            NodeEnum::AlterOperatorStmt(s) => self.named_functions(&s.options),
            NodeEnum::CreateFdwStmt(s) => self.named_functions(&s.func_options),
            NodeEnum::AlterFdwStmt(s) => self.named_functions(&s.func_options),
            NodeEnum::CreatePlangStmt(s) => {
                for name in [&s.plhandler, &s.plinline, &s.plvalidator] {
                    self.executes(Name::of(name), None, start);
                }
            }
            NodeEnum::CreateAmStmt(s) => {
                self.executes(Name::of(&s.handler_name), None, start);
            }
            NodeEnum::CreateConversionStmt(s) => {
                self.executes(Name::of(&s.func_name), None, start);
            }
            NodeEnum::CreateCastStmt(s) => self.signature(&s.func),
            NodeEnum::CreateTransformStmt(s) => {
                self.signature(&s.fromsql);
                self.signature(&s.tosql);
            }
            NodeEnum::CreateOpClassStmt(s) => self.support_functions(&s.items),
            NodeEnum::AlterOpFamilyStmt(s) if !s.is_drop => self.support_functions(&s.items),
            NodeEnum::CreateStatsStmt(s) => {
                for part in &s.exprs {
                    if let Some(NodeEnum::StatsElem(e)) = &part.node {
                        self.maybe(&e.expr);
                    }
                }
            }
            NodeEnum::CreatePublicationStmt(s) => self.published(&s.pubobjects),
            NodeEnum::AlterPublicationStmt(s) => {
                if s.action != AlterPublicationAction::ApDropObjects as i32 {
                    self.published(&s.pubobjects);
                }
            }
            NodeEnum::ImportForeignSchemaStmt(_) => {
                let detail = "the tables that this imports are not known";
                self.report("unsupported_statement", detail, start);
            }
            NodeEnum::RuleStmt(s) => {
                let Some(table) = &s.relation else { return };
                let outer = self.save();
                let name = on_table(&s.rulename, table);
                self.owner = self
                    .define("rule", name, start, false, None)
                    .or(outer.owner);
                self.table("FIRES_ON", table);
                self.maybe(&s.where_clause);
                self.all(&s.actions);
                self.restore(outer);
            }
            NodeEnum::CreateSchemaStmt(s) => {
                let role = || s.authrole.as_ref().map(|r| r.rolename.clone());
                let name = Some(s.schemaname.clone()).filter(|n| !n.is_empty());
                self.new_schema = name.or_else(role).filter(|n| !n.is_empty());
                s.schema_elts.iter().for_each(|e| self.utility(e));
                self.new_schema = None;
            }
            NodeEnum::AlterTableStmt(s) => self.alter_table(s),
            NodeEnum::IndexStmt(s) => {
                self.all(&s.index_params);
                self.maybe(&s.where_clause);
            }
            NodeEnum::CreatePolicyStmt(s) => {
                self.maybe(&s.qual);
                self.maybe(&s.with_check);
            }
            NodeEnum::AlterPolicyStmt(s) => {
                self.maybe(&s.qual);
                self.maybe(&s.with_check);
            }
            NodeEnum::CreateDomainStmt(s) => self.all(&s.constraints),
            NodeEnum::AlterDomainStmt(s) => self.maybe(&s.def),
            NodeEnum::DropStmt(s) => self.drop(s),
            NodeEnum::RenameStmt(s) if is_known(s.rename_type) => {
                self.report("unsupported_statement", RENAMED, start);
            }
            NodeEnum::AlterObjectSchemaStmt(s) if is_known(s.object_type) => {
                self.report("unsupported_statement", RENAMED, start);
            }
            NodeEnum::AlterFunctionStmt(s) => {
                self.named_functions(&s.actions);
                let sets = |e: &DefElem| match e.arg.as_ref().and_then(|a| a.node.as_ref()) {
                    Some(NodeEnum::VariableSetStmt(s)) => s.name == "search_path",
                    _ => false,
                };
                if elements(&s.actions).any(sets) {
                    let detail = "ALTER sets the search_path of a function; its body is analyzed without that";
                    self.report("unsupported_statement", detail, start);
                }
            }
            NodeEnum::TruncateStmt(s) => self.tables("WRITES", &s.relations),
            NodeEnum::CopyStmt(s) => {
                let kind = if s.is_from { "WRITES" } else { "READS" };
                s.relation.iter().for_each(|t| self.table(kind, t));
                self.maybe(&s.query);
                self.maybe(&s.where_clause);
            }
            NodeEnum::RefreshMatViewStmt(s) => {
                s.relation.iter().for_each(|t| self.table("WRITES", t));
            }
            NodeEnum::CallStmt(s) => {
                if let Some(call) = &s.funccall {
                    self.call(call, PROCEDURES);
                }
            }
            NodeEnum::DoStmt(s) => {
                let mut code = None;
                let mut language = "plpgsql".to_owned();
                for e in elements(&s.args) {
                    let value = e.arg.as_deref().and_then(text);
                    match e.defname.as_str() {
                        "as" => code = value.map(|v| (v, e.location)),
                        _ => language = value.unwrap_or_default().to_owned(),
                    }
                }
                if let Some((code, at)) = code {
                    let at = usize::try_from(at).unwrap_or(0);
                    let token = self.tokens.iter().find(|t| t.start >= at).copied();
                    self.string_body(&language, code, token);
                }
            }
            NodeEnum::VariableSetStmt(s) => self.set(s),
            NodeEnum::TransactionStmt(s) => self.transaction(s),
            NodeEnum::DiscardStmt(s) => {
                let all = s.target == DiscardMode::DiscardAll as i32;
                if all {
                    self.flow.session.change_path(Path::Default, false);
                }
                if all || s.target == DiscardMode::DiscardTemp as i32 {
                    self.flow.session.discard_temporary();
                }
            }
            NodeEnum::ExplainStmt(s) => {
                let before = self.save();
                s.query.iter().for_each(|q| self.utility(q));
                if !elements(&s.options).any(is_analyze) {
                    self.restore(before);
                }
            }
            NodeEnum::PrepareStmt(s) => {
                self.prepared.insert(s.name.clone());
                // What it changes happens with EXECUTE, if ever.
                let before = self.flow.session.clone();
                s.query.iter().for_each(|q| self.utility(q));
                self.flow.session = self.flow.session.merge(&before);
            }
            NodeEnum::ExecuteStmt(s) => {
                if !self.prepared.contains(&s.name) {
                    let detail = "EXECUTE of a statement that this file does not prepare";
                    self.report("dynamic_sql", detail, start);
                }
                self.all(&s.params);
            }
            NodeEnum::DeclareCursorStmt(s) => self.maybe(&s.query),
            NodeEnum::SelectStmt(_)
            | NodeEnum::InsertStmt(_)
            | NodeEnum::UpdateStmt(_)
            | NodeEnum::DeleteStmt(_)
            | NodeEnum::MergeStmt(_)
            | NodeEnum::PlassignStmt(_) => self.inner(node),
            // The guards above leave these. Nex does not use the names of other objects.
            NodeEnum::RenameStmt(_)
            | NodeEnum::AlterObjectSchemaStmt(_)
            | NodeEnum::AlterOpFamilyStmt(_)
            // They name no table or function, or change nothing about what depends on what.
            | NodeEnum::GrantStmt(_)
            | NodeEnum::GrantRoleStmt(_)
            | NodeEnum::AlterDefaultPrivilegesStmt(_)
            | NodeEnum::CreateRoleStmt(_)
            | NodeEnum::AlterRoleStmt(_)
            | NodeEnum::AlterRoleSetStmt(_)
            | NodeEnum::DropRoleStmt(_)
            | NodeEnum::AlterOwnerStmt(_)
            | NodeEnum::DropOwnedStmt(_)
            | NodeEnum::ReassignOwnedStmt(_)
            | NodeEnum::CommentStmt(_)
            | NodeEnum::SecLabelStmt(_)
            | NodeEnum::LockStmt(_)
            | NodeEnum::VacuumStmt(_)
            | NodeEnum::ClusterStmt(_)
            | NodeEnum::ReindexStmt(_)
            | NodeEnum::CheckPointStmt(_)
            | NodeEnum::VariableShowStmt(_)
            | NodeEnum::ConstraintsSetStmt(_)
            | NodeEnum::DeallocateStmt(_)
            | NodeEnum::FetchStmt(_)
            | NodeEnum::ClosePortalStmt(_)
            | NodeEnum::NotifyStmt(_)
            | NodeEnum::ListenStmt(_)
            | NodeEnum::UnlistenStmt(_)
            | NodeEnum::LoadStmt(_)
            | NodeEnum::CreateSeqStmt(_)
            | NodeEnum::AlterSeqStmt(_)
            | NodeEnum::CompositeTypeStmt(_)
            | NodeEnum::CreateEnumStmt(_)
            | NodeEnum::AlterEnumStmt(_)
            | NodeEnum::AlterCollationStmt(_)
            | NodeEnum::CreateOpFamilyStmt(_)
            | NodeEnum::AlterTsdictionaryStmt(_)
            | NodeEnum::AlterTsconfigurationStmt(_)
            | NodeEnum::AlterStatsStmt(_)
            | NodeEnum::AlterEventTrigStmt(_)
            | NodeEnum::CreateExtensionStmt(_)
            | NodeEnum::AlterExtensionStmt(_)
            | NodeEnum::AlterExtensionContentsStmt(_)
            | NodeEnum::AlterObjectDependsStmt(_)
            | NodeEnum::CreateForeignServerStmt(_)
            | NodeEnum::AlterForeignServerStmt(_)
            | NodeEnum::CreateUserMappingStmt(_)
            | NodeEnum::AlterUserMappingStmt(_)
            | NodeEnum::DropUserMappingStmt(_)
            | NodeEnum::CreateSubscriptionStmt(_)
            | NodeEnum::AlterSubscriptionStmt(_)
            | NodeEnum::DropSubscriptionStmt(_)
            | NodeEnum::CreateTableSpaceStmt(_)
            | NodeEnum::AlterTableSpaceOptionsStmt(_)
            | NodeEnum::AlterTableMoveAllStmt(_)
            | NodeEnum::DropTableSpaceStmt(_)
            | NodeEnum::CreatedbStmt(_)
            | NodeEnum::AlterDatabaseStmt(_)
            | NodeEnum::AlterDatabaseSetStmt(_)
            | NodeEnum::AlterDatabaseRefreshCollStmt(_)
            | NodeEnum::DropdbStmt(_)
            | NodeEnum::AlterSystemStmt(_) => {}
            _ => self.report("unsupported_statement", UNKNOWN, start),
        }
    }

    fn transaction(&mut self, s: &TransactionStmt) {
        // The code of a procedure is always in a transaction.
        let next = s.chain || self.depth > 0;
        match TransactionStmtKind::try_from(s.kind) {
            Ok(TransactionStmtKind::TransStmtBegin | TransactionStmtKind::TransStmtStart) => {
                self.flow.begin();
            }
            Ok(TransactionStmtKind::TransStmtCommit | TransactionStmtKind::TransStmtPrepare) => {
                self.flow.commit(next);
            }
            Ok(TransactionStmtKind::TransStmtRollback) => self.flow.rollback(next),
            Ok(TransactionStmtKind::TransStmtSavepoint) => self.flow.savepoint(&s.savepoint_name),
            Ok(TransactionStmtKind::TransStmtRelease) => self.flow.release(&s.savepoint_name),
            Ok(TransactionStmtKind::TransStmtRollbackTo) => {
                self.flow.rollback_to(&s.savepoint_name);
            }
            _ => {}
        }
    }

    fn drop(&mut self, s: &DropStmt) {
        let is = |kinds: [ObjectType; 2]| kinds.iter().any(|&kind| s.remove_type == kind as i32);
        let targets = if is([ObjectType::ObjectTable, ObjectType::ObjectForeignTable]) {
            &TABLES[..1]
        } else if is([ObjectType::ObjectView, ObjectType::ObjectMatview]) {
            &TABLES[1..]
        } else {
            return;
        };
        for object in &s.objects {
            let Some(NodeEnum::List(parts)) = &object.node else {
                continue;
            };
            let Some(name) = Name::of(&parts.items) else {
                continue;
            };
            let hidden = self.hides(&name);
            let is_own = |schema: &String| schema.starts_with("pg_temp");
            if name.schema.as_ref().is_none_or(is_own) {
                self.flow.session.remove_temporary(&name.name);
            }
            if self.in_body && hidden != Some(true) {
                if s.missing_ok && name.schema.is_none() {
                    let index = self.found.references.len();
                    self.dropped.insert(name.name.clone(), index);
                }
                let uncertain = hidden.is_some();
                self.refer("DROPS", targets, name, self.line(0), uncertain, None);
            }
        }
    }

    /// Tables of a publication and which of their rows it has.
    fn published(&mut self, objects: &[Node]) {
        for object in objects {
            if let Some(NodeEnum::PublicationObjSpec(object)) = &object.node {
                let PublicationObjSpec { pubtable, .. } = &**object;
                if let Some(table) = pubtable {
                    table.relation.iter().for_each(|t| self.table("READS", t));
                    self.maybe(&table.where_clause);
                }
            }
        }
    }

    fn define_table(&mut self, kind: &str, table: &RangeVar) -> Option<usize> {
        let name = Name::table(table);
        self.define(kind, name, self.line_of(table.location), false, None)
    }

    fn create_table(&mut self, s: &CreateStmt) {
        let Some(table) = &s.relation else { return };
        let outer = self.save();
        self.new_table(table);
        self.all(&s.table_elts);
        self.all(&s.constraints);
        if let Some(spec) = &s.partspec {
            self.all(&spec.part_params);
        }
        self.bound(&s.partbound);
        self.tables("INHERITS", &s.inh_relations);
        self.leave_table(outer, table, s.oncommit, s.if_not_exists);
    }

    /// Which rows a partition has.
    fn bound(&mut self, bound: &Option<PartitionBoundSpec>) {
        let Some(bound) = bound else { return };
        self.all(&bound.listdatums);
        self.all(&bound.lowerdatums);
        self.all(&bound.upperdatums);
    }

    /// A temporary table is no object, but hides others.
    fn new_table(&mut self, table: &RangeVar) {
        if is_temporary(table) {
            return;
        }
        if self.in_body {
            self.table("WRITES", table);
        }
        self.owner = self.define_table("table", table).or(self.owner);
    }

    fn leave_table(&mut self, outer: Saved, table: &RangeVar, on_commit: i32, optional: bool) {
        self.restore(outer);
        if is_temporary(table) {
            let stays = on_commit != OnCommitAction::OncommitDrop as i32;
            self.hide(table, stays, optional);
        }
    }

    /// From here on the name means a temporary table.
    fn hide(&mut self, table: &RangeVar, stays: bool, optional: bool) {
        let name = &table.relname;
        self.flow.session.add_temporary(name, stays, optional);
        // `DROP TABLE IF EXISTS` before it was probably for the one of the last call.
        let dropped = self.dropped.remove(name);
        let dropped = dropped.and_then(|index| self.found.references.get_mut(index));
        if let Some(r) = dropped.filter(|r| r.from == self.owner && r.name == *name) {
            r.uncertain = true;
        }
    }

    fn create_table_as(&mut self, s: &CreateTableAsStmt) {
        let table = s.into.as_ref().and_then(|i| i.rel.as_ref());
        let Some(table) = table else { return };
        let outer = self.save();
        if s.objtype == ObjectType::ObjectMatview as i32 {
            self.owner = self.define_table("view", table).or(self.owner);
        } else {
            self.new_table(table);
        }
        if let Some(query) = &s.query {
            self.utility(query);
        }
        let on_commit = s.into.as_ref().map_or(0, |i| i.on_commit);
        self.leave_table(outer, table, on_commit, s.if_not_exists);
    }

    /// `SELECT ... INTO orders` makes a table. The definition has no query of its own.
    fn select_into(&mut self, into: &Option<Box<IntoClause>>) {
        let Some(table) = into.as_ref().and_then(|i| i.rel.as_ref()) else {
            return;
        };
        let outer = self.save();
        self.new_table(table);
        self.leave_table(outer, table, 0, false);
    }

    fn alter_table(&mut self, s: &AlterTableStmt) {
        let Some(table) = &s.relation else { return };
        let is = |kind: ObjectType| s.objtype == kind as i32;
        let kind = if is(ObjectType::ObjectTable) || is(ObjectType::ObjectForeignTable) {
            "table"
        } else if is(ObjectType::ObjectView) || is(ObjectType::ObjectMatview) {
            "view"
        } else {
            return;
        };
        let commands: Vec<_> = s
            .cmds
            .iter()
            .filter_map(|c| match c.node.as_ref()? {
                NodeEnum::AlterTableCmd(c) => Some(c),
                _ => None,
            })
            .filter(|c| c.subtype != AlterTableType::AtChangeOwner as i32)
            .collect();
        let name = Name::table(table);
        let hidden = self.hides(&name);
        if commands.is_empty() || hidden == Some(true) {
            return;
        }
        let outer = self.save();
        let line = self.line_of(table.location);
        if hidden.is_some() {
            self.refer("ALTERS", &[kind], name, line, true, None);
        } else {
            self.owner = self.define(kind, name, line, true, None).or(outer.owner);
        }
        for command in commands {
            match command.def.as_ref().and_then(|d| d.node.as_ref()) {
                Some(NodeEnum::PartitionCmd(c)) => {
                    let attaches = command.subtype == AlterTableType::AtAttachPartition as i32;
                    if let Some(child) = c.name.as_ref().filter(|_| attaches) {
                        let parent = std::mem::replace(&mut self.owner, outer.owner);
                        let line = self.line_of(child.location);
                        let name = Name::table(child);
                        if let Some(child) = self.define("table", name, line, true, None) {
                            self.owner = Some(child);
                            self.table("INHERITS", table);
                            self.bound(&c.bound);
                        }
                        self.owner = parent;
                    }
                }
                Some(NodeEnum::RangeVar(parent)) => {
                    if command.subtype == AlterTableType::AtAddInherit as i32 {
                        self.table("INHERITS", parent);
                    }
                }
                Some(node @ (NodeEnum::ColumnDef(_) | NodeEnum::Constraint(_))) => self.inner(node),
                Some(node)
                    if command.subtype == AlterTableType::AtColumnDefault as i32
                        || command.subtype == AlterTableType::AtSetExpression as i32 =>
                {
                    self.inner(node);
                }
                // The others have settings, or names of parts of the table itself.
                _ => {}
            }
        }
        self.restore(outer);
    }

    fn trigger(&mut self, s: &CreateTrigStmt) {
        let Some(table) = &s.relation else { return };
        let outer = self.save();
        let start = self.line(0);
        let name = on_table(&s.trigname, table);
        self.owner = self
            .define("trigger", name, start, false, None)
            .or(outer.owner);
        self.table("FIRES_ON", table);
        if let Some(other) = &s.constrrel {
            self.table("REFERENCES", other);
        }
        self.maybe(&s.when_clause);
        let function = Name::of(&s.funcname);
        let names = s.transition_rels.iter().filter_map(|n| match &n.node {
            Some(NodeEnum::TriggerTransition(t)) => Some(t.name.clone()),
            _ => None,
        });
        let names: Vec<_> = names.collect();
        if let Some(function) = function.clone().filter(|_| !names.is_empty()) {
            self.transitions.push((function, names));
        }
        self.executes(function, Some(0), start);
        self.restore(outer);
    }

    /// A function that a statement names without calling it.
    fn executes(&mut self, name: Option<Name>, count: Option<u32>, line: u32) {
        let Some(name) = name else { return };
        let builtin = name.schema.is_none() && is_builtin(&name.name);
        let arguments = count.map(|count| Arguments {
            count,
            ..Arguments::default()
        });
        self.refer("EXECUTES", FUNCTIONS, name, line, builtin, arguments);
    }

    /// The same with the types of its parameters.
    fn signature(&mut self, function: &Option<ObjectWithArgs>) {
        let Some(function) = function else { return };
        let count = function.objargs.len() as u32;
        let count = (!function.args_unspecified).then_some(count);
        self.executes(Name::of(&function.objname), count, self.line(0));
    }

    /// `FUNCTION 1 compare(int, int)` in classes and families of operators.
    fn support_functions(&mut self, items: &[Node]) {
        const FUNCTION: i32 = 2;
        for item in items {
            if let Some(NodeEnum::CreateOpClassItem(item)) = &item.node {
                if item.itemtype == FUNCTION {
                    self.signature(&item.name);
                }
            }
        }
    }

    /// Options like `SFUNC = add_one` or `HANDLER f`.
    fn named_functions(&mut self, options: &[Node]) {
        const KNOWN: &[&str] = &[
            // Aggregates
            "sfunc",
            "sfunc1",
            "finalfunc",
            "combinefunc",
            "serialfunc",
            "deserialfunc",
            "msfunc",
            "minvfunc",
            "mfinalfunc",
            // Operators
            "function",
            "procedure",
            "restrict",
            "join",
            // Types
            "input",
            "output",
            "receive",
            "send",
            "typmod_in",
            "typmod_out",
            "analyze",
            "subscript",
            "canonical",
            "subtype_diff",
            // Parsers and templates of text search
            "start",
            "gettoken",
            "end",
            "headline",
            "lextypes",
            "init",
            "lexize",
            // Foreign-data wrappers and functions
            "handler",
            "validator",
            "support",
        ];
        for e in elements(options).filter(|e| KNOWN.contains(&e.defname.as_str())) {
            let Some(value) = e.arg.as_deref() else {
                continue;
            };
            let name = match &value.node {
                Some(NodeEnum::TypeName(t)) => Name::of(&t.names),
                Some(NodeEnum::List(list)) => Name::of(&list.items),
                _ => Name::of(std::slice::from_ref(value)),
            };
            self.executes(name, None, self.line_of(e.location));
        }
    }

    /// Aggregates, operators, types and parts of text search.
    fn define_other(&mut self, s: &DefineStmt) {
        let is = |kind: ObjectType| s.kind == kind as i32;
        let outer = self.save();
        let line = self.line(0);
        if is(ObjectType::ObjectAggregate) {
            let parameters = s.args.iter().find_map(|n| match &n.node {
                Some(NodeEnum::List(list)) => Some(list.items.as_slice()),
                _ => None,
            });
            let overload = overload(parameters.unwrap_or_default(), false);
            let old = s.oldstyle || overload.is_none();
            let overload = overload.filter(|_| !old);
            if let Some(name) = Name::of(&s.defnames) {
                self.owner = self.define("aggregate", name, line, false, overload);
            }
        } else if is(ObjectType::ObjectCollation) || is(ObjectType::ObjectTsdictionary) {
            // Their options are no functions.
            return;
        }
        self.named_functions(&s.definition);
        self.restore(outer);
    }

    // ---- Functions ---------------------------------------------------------------------

    fn function(&mut self, s: &CreateFunctionStmt) {
        let outer = self.save();
        let kind = if s.is_procedure {
            "procedure"
        } else {
            "function"
        };
        let start = self.line(0);
        if let Some(name) = Name::of(&s.funcname) {
            let overload = overload(&s.parameters, s.is_procedure);
            self.owner = self
                .define(kind, name, start, false, overload)
                .or(self.owner);
        }
        self.all(&s.parameters);
        let mut language = "sql".to_owned();
        let mut code = None;
        let mut path = Path::Default;
        for e in elements(&s.options) {
            let value = e.arg.as_ref().and_then(|a| a.node.as_ref());
            match (e.defname.as_str(), value) {
                ("language", Some(NodeEnum::String(name))) => language.clone_from(&name.sval),
                ("as", Some(NodeEnum::List(list))) => {
                    code = list.items.first().and_then(text).map(|t| (t, e.location));
                }
                ("set", Some(NodeEnum::VariableSetStmt(s))) if s.name == "search_path" => {
                    path = match s.kind == VariableSetKind::VarSetCurrent as i32 {
                        true => self.flow.session.path().clone(),
                        false => path_of(s),
                    };
                }
                _ => {}
            }
        }
        self.named_functions(&s.options);
        self.in_body = true;
        if let Some(body) = &s.sql_body {
            // PostgreSQL looks these names up now, with the path of the script.
            self.body_node(body);
        } else if let Some((code, at)) = code {
            // The path of the caller decides, unless the function has its own.
            self.flow.session = Session::new(path);
            let at = usize::try_from(at).unwrap_or(0);
            let mut tokens = self.tokens.iter().skip_while(|t| t.start < at);
            let token = tokens.nth(1).copied();
            self.string_body(&language, code, token);
        }
        self.restore(outer);
    }

    /// `BEGIN ATOMIC` holds lists of statements.
    fn body_node(&mut self, node: &Node) {
        match &node.node {
            Some(NodeEnum::List(list)) => list.items.iter().for_each(|n| self.body_node(n)),
            Some(NodeEnum::ReturnStmt(s)) => self.maybe(&s.returnval),
            _ => self.utility(node),
        }
    }

    /// `value` is what the parser found in the token. Its characters have another place in
    /// the file when the string has escapes.
    fn string_body(&mut self, language: &str, value: &str, token: Option<Token>) {
        let line = self.line(token.map_or(0, |t| t.start));
        if !matches!(language, "sql" | "plpgsql") {
            if language != "internal" {
                let language: String = language.chars().filter(|c| *c != VARIABLE).collect();
                let detail = format!("the body is in the language {language}");
                self.report("external_code", detail, line);
            }
            return;
        }
        let sql = self.sql.clone();
        let decoded = token.and_then(|t| Some((t, lex::decode(t.of(&sql))?)));
        let Some((token, (_, points))) = decoded.filter(|(_, (text, _))| text == value) else {
            let detail = "the body is a string of a form that nex does not know";
            self.report("analysis_failed", detail, line);
            return;
        };
        let session = self.flow.enter_body();
        self.nested(shifted(points, token.start), |walker| match language {
            "sql" => walker.run(value, Style::Plain),
            _ => plpgsql::run(walker, value),
        });
        self.flow.leave_body(session);
        self.body = Some(token.start);
    }

    /// Analyze a text inside of the current one.
    pub fn nested(&mut self, points: Vec<(usize, usize)>, run: impl FnOnce(&mut Self)) {
        let place = Place::inside(&self.place, points);
        let outer = std::mem::replace(&mut self.place, place);
        let expressions = std::mem::take(&mut self.expressions);
        self.depth += 1;
        run(self);
        self.depth -= 1;
        self.expressions = expressions;
        self.place = outer;
    }

    // ---- Settings ----------------------------------------------------------------------

    fn set(&mut self, s: &VariableSetStmt) {
        let all = s.kind == VariableSetKind::VarResetAll as i32;
        if s.name == "standard_conforming_strings" {
            let value = s.args.first().and_then(text);
            if value.is_some_and(|v| v.eq_ignore_ascii_case("off")) {
                let detail = "standard_conforming_strings = off is not supported; strings are read as if it was on";
                self.report("unsupported_statement", detail, self.line(0));
            }
        }
        if s.name == "search_path" || all {
            self.flow.session.change_path(path_of(s), s.is_local);
        }
    }

    fn set_config(&mut self, args: &[Node]) {
        if args.first().and_then(text) != Some("search_path") {
            return;
        }
        let path = args.get(1).and_then(text);
        let path = path.map_or(Path::Unknown, Path::parse);
        let local = match args.get(2).and_then(|n| n.node.as_ref()) {
            Some(NodeEnum::AConst(c)) => match &c.val {
                Some(a_const::Val::Boolval(b)) => b.boolval,
                _ => false,
            },
            _ => false,
        };
        self.flow.session.change_path(path, local);
    }

    // ---- Queries and expressions -------------------------------------------------------

    fn all(&mut self, nodes: &[Node]) {
        nodes.iter().for_each(|node| self.node(node));
    }

    fn maybe(&mut self, node: &Option<Box<Node>>) {
        node.iter().for_each(|node| self.node(node));
    }

    fn node(&mut self, node: &Node) {
        if let Some(node) = &node.node {
            self.inner(node);
        }
    }

    fn with(&mut self, with: &Option<WithClause>) {
        let Some(with) = with else { return };
        let all = with.ctes.iter().filter_map(|n| match n.node.as_ref()? {
            NodeEnum::CommonTableExpr(e) => Some(&**e),
            _ => None,
        });
        let all: Vec<&CommonTableExpr> = all.collect();
        if with.recursive {
            self.expressions
                .extend(all.iter().map(|e| e.ctename.clone()));
        }
        for e in all {
            self.maybe(&e.ctequery);
            if !with.recursive {
                self.expressions.push(e.ctename.clone());
            }
        }
    }

    fn select(&mut self, s: &SelectStmt) {
        self.parts(s);
        // The query cannot see the table that it makes. The first SELECT of a UNION names it.
        let mut first = s;
        while let Some(side) = &first.larg {
            first = side;
        }
        self.select_into(&first.into_clause);
    }

    fn parts(&mut self, s: &SelectStmt) {
        let visible = self.expressions.len();
        self.with(&s.with_clause);
        for side in [&s.larg, &s.rarg].into_iter().flatten() {
            self.parts(side);
        }
        for part in [
            &s.distinct_clause,
            &s.target_list,
            &s.from_clause,
            &s.group_clause,
            &s.window_clause,
            &s.values_lists,
            &s.sort_clause,
        ] {
            self.all(part);
        }
        for part in [
            &s.where_clause,
            &s.having_clause,
            &s.limit_offset,
            &s.limit_count,
        ] {
            self.maybe(part);
        }
        self.expressions.truncate(visible);
    }

    fn window(&mut self, window: &Option<Box<WindowDef>>) {
        let Some(w) = window else { return };
        self.all(&w.partition_clause);
        self.all(&w.order_clause);
        self.maybe(&w.start_offset);
        self.maybe(&w.end_offset);
    }

    fn json(&mut self, value: &Option<Box<JsonValueExpr>>) {
        if let Some(value) = value {
            self.maybe(&value.raw_expr);
        }
    }

    fn behavior(&mut self, all: [&Option<Box<JsonBehavior>>; 2]) {
        for behavior in all.into_iter().flatten() {
            self.maybe(&behavior.expr);
        }
    }

    fn json_path(&mut self, path: &Option<Box<JsonTablePathSpec>>) {
        if let Some(path) = path {
            self.maybe(&path.string);
        }
    }

    fn written(&mut self, table: &Option<RangeVar>) {
        table.iter().for_each(|table| self.table("WRITES", table));
    }

    /// Every part of a query. What is unknown becomes a gap, so nothing is missing silently.
    fn inner(&mut self, node: &NodeEnum) {
        let visible = self.expressions.len();
        match node {
            NodeEnum::SelectStmt(s) => self.select(s),
            NodeEnum::InsertStmt(s) => {
                self.with(&s.with_clause);
                self.written(&s.relation);
                self.all(&s.cols);
                self.maybe(&s.select_stmt);
                if let Some(c) = &s.on_conflict_clause {
                    if let Some(i) = &c.infer {
                        self.all(&i.index_elems);
                        self.maybe(&i.where_clause);
                    }
                    self.all(&c.target_list);
                    self.maybe(&c.where_clause);
                }
                s.returning_clause.iter().for_each(|r| self.all(&r.exprs));
            }
            NodeEnum::UpdateStmt(s) => {
                self.with(&s.with_clause);
                self.written(&s.relation);
                self.all(&s.target_list);
                self.all(&s.from_clause);
                self.maybe(&s.where_clause);
                s.returning_clause.iter().for_each(|r| self.all(&r.exprs));
            }
            NodeEnum::DeleteStmt(s) => {
                self.with(&s.with_clause);
                self.written(&s.relation);
                self.all(&s.using_clause);
                self.maybe(&s.where_clause);
                s.returning_clause.iter().for_each(|r| self.all(&r.exprs));
            }
            NodeEnum::MergeStmt(s) => {
                self.with(&s.with_clause);
                self.written(&s.relation);
                self.maybe(&s.source_relation);
                self.maybe(&s.join_condition);
                self.all(&s.merge_when_clauses);
                s.returning_clause.iter().for_each(|r| self.all(&r.exprs));
            }
            NodeEnum::MergeWhenClause(c) => {
                self.maybe(&c.condition);
                self.all(&c.target_list);
                self.all(&c.values);
            }
            NodeEnum::PlassignStmt(s) => {
                self.all(&s.indirection);
                s.val.iter().for_each(|s| self.select(s));
            }
            NodeEnum::RangeVar(table) => {
                let known =
                    table.schemaname.is_empty() && self.expressions.contains(&table.relname);
                if !known {
                    self.table("READS", table);
                }
            }
            NodeEnum::FuncCall(call) => self.call(call, FUNCTIONS),
            NodeEnum::List(list) => self.all(&list.items),
            NodeEnum::SubLink(s) => {
                self.maybe(&s.testexpr);
                self.maybe(&s.subselect);
            }
            NodeEnum::RangeSubselect(s) => self.maybe(&s.subquery),
            NodeEnum::RangeFunction(f) => self.all(&f.functions),
            NodeEnum::RangeTableSample(s) => {
                self.maybe(&s.relation);
                self.all(&s.args);
                self.maybe(&s.repeatable);
            }
            NodeEnum::JoinExpr(j) => {
                self.maybe(&j.larg);
                self.maybe(&j.rarg);
                self.maybe(&j.quals);
            }
            NodeEnum::AExpr(e) => {
                self.maybe(&e.lexpr);
                self.maybe(&e.rexpr);
            }
            NodeEnum::BoolExpr(e) => self.all(&e.args),
            NodeEnum::AIndices(i) => {
                self.maybe(&i.lidx);
                self.maybe(&i.uidx);
            }
            NodeEnum::AIndirection(i) => {
                self.maybe(&i.arg);
                self.all(&i.indirection);
            }
            NodeEnum::AArrayExpr(a) => self.all(&a.elements),
            NodeEnum::ResTarget(t) => {
                self.all(&t.indirection);
                self.maybe(&t.val);
            }
            NodeEnum::MultiAssignRef(r) => {
                // `(a, b) = (SELECT ...)` repeats its query for every column.
                if r.colno <= 1 {
                    self.maybe(&r.source);
                }
            }
            NodeEnum::TypeCast(c) => self.maybe(&c.arg),
            NodeEnum::CollateClause(c) => self.maybe(&c.arg),
            NodeEnum::SortBy(s) => self.maybe(&s.node),
            NodeEnum::WindowDef(w) => self.window(&Some(w.clone())),
            NodeEnum::CaseExpr(c) => {
                self.maybe(&c.arg);
                self.all(&c.args);
                self.maybe(&c.defresult);
            }
            NodeEnum::CaseWhen(w) => {
                self.maybe(&w.expr);
                self.maybe(&w.result);
            }
            NodeEnum::RowExpr(r) => self.all(&r.args),
            NodeEnum::CoalesceExpr(c) => self.all(&c.args),
            NodeEnum::MinMaxExpr(m) => self.all(&m.args),
            NodeEnum::NullTest(t) => self.maybe(&t.arg),
            NodeEnum::BooleanTest(t) => self.maybe(&t.arg),
            NodeEnum::GroupingSet(g) => self.all(&g.content),
            NodeEnum::GroupingFunc(g) => self.all(&g.args),
            NodeEnum::NamedArgExpr(a) => self.maybe(&a.arg),
            NodeEnum::IndexElem(e) => self.maybe(&e.expr),
            NodeEnum::PartitionElem(e) => self.maybe(&e.expr),
            NodeEnum::FunctionParameter(p) => self.maybe(&p.defexpr),
            NodeEnum::ColumnDef(c) => {
                self.maybe(&c.raw_default);
                self.all(&c.constraints);
            }
            NodeEnum::Constraint(c) => {
                if let Some(table) = &c.pktable {
                    self.table("REFERENCES", table);
                }
                self.maybe(&c.raw_expr);
                self.all(&c.exclusions);
                self.maybe(&c.where_clause);
            }
            NodeEnum::TableLikeClause(l) => {
                l.relation.iter().for_each(|t| self.table("REFERENCES", t));
            }
            NodeEnum::XmlExpr(x) => {
                self.all(&x.named_args);
                self.all(&x.args);
            }
            NodeEnum::XmlSerialize(x) => self.maybe(&x.expr),
            NodeEnum::RangeTableFunc(t) => {
                self.all(&t.namespaces);
                self.maybe(&t.docexpr);
                self.maybe(&t.rowexpr);
                self.all(&t.columns);
            }
            NodeEnum::RangeTableFuncCol(c) => {
                self.maybe(&c.colexpr);
                self.maybe(&c.coldefexpr);
            }
            NodeEnum::JsonObjectConstructor(j) => self.all(&j.exprs),
            NodeEnum::JsonArrayConstructor(j) => self.all(&j.exprs),
            NodeEnum::JsonArrayQueryConstructor(j) => self.maybe(&j.query),
            NodeEnum::JsonObjectAgg(j) => {
                if let Some(pair) = &j.arg {
                    self.maybe(&pair.key);
                    self.json(&pair.value);
                }
                if let Some(c) = &j.constructor {
                    self.maybe(&c.agg_filter);
                    self.all(&c.agg_order);
                    self.window(&c.over);
                }
            }
            NodeEnum::JsonArrayAgg(j) => {
                self.json(&j.arg);
                if let Some(c) = &j.constructor {
                    self.maybe(&c.agg_filter);
                    self.all(&c.agg_order);
                    self.window(&c.over);
                }
            }
            NodeEnum::JsonKeyValue(j) => {
                self.maybe(&j.key);
                self.json(&j.value);
            }
            NodeEnum::JsonValueExpr(j) => self.maybe(&j.raw_expr),
            NodeEnum::JsonParseExpr(j) => self.json(&j.expr),
            NodeEnum::JsonScalarExpr(j) => self.maybe(&j.expr),
            NodeEnum::JsonSerializeExpr(j) => self.json(&j.expr),
            NodeEnum::JsonIsPredicate(j) => self.maybe(&j.expr),
            NodeEnum::JsonArgument(j) => self.json(&j.val),
            NodeEnum::JsonFuncExpr(j) => {
                self.json(&j.context_item);
                self.maybe(&j.pathspec);
                self.all(&j.passing);
                self.behavior([&j.on_empty, &j.on_error]);
            }
            NodeEnum::JsonTable(j) => {
                self.json(&j.context_item);
                self.json_path(&j.pathspec);
                self.all(&j.passing);
                self.all(&j.columns);
                self.behavior([&j.on_error, &None]);
            }
            NodeEnum::JsonTableColumn(j) => {
                self.json_path(&j.pathspec);
                self.all(&j.columns);
                self.behavior([&j.on_empty, &j.on_error]);
            }
            // Rules and BEGIN ATOMIC can hold them.
            NodeEnum::NotifyStmt(_) | NodeEnum::CallStmt(_) => {
                self.utility(&Node {
                    node: Some(node.clone()),
                });
            }
            NodeEnum::ColumnRef(_)
            | NodeEnum::ParamRef(_)
            | NodeEnum::AConst(_)
            | NodeEnum::AStar(_)
            | NodeEnum::SetToDefault(_)
            | NodeEnum::CurrentOfExpr(_)
            | NodeEnum::SqlvalueFunction(_)
            | NodeEnum::String(_)
            | NodeEnum::Integer(_)
            | NodeEnum::Float(_)
            | NodeEnum::Boolean(_)
            | NodeEnum::BitString(_)
            | NodeEnum::TypeName(_) => {}
            _ => self.report("unsupported_statement", UNKNOWN, self.line(0)),
        }
        self.expressions.truncate(visible);
    }
}

const UNKNOWN: &str = "a part of this statement is of a form that nex does not know";
const RENAMED: &str = "an object gets another name or schema; nex knows only the old one";

/// Kinds whose names nex uses.
fn is_known(kind: i32) -> bool {
    [
        ObjectType::ObjectTable,
        ObjectType::ObjectForeignTable,
        ObjectType::ObjectView,
        ObjectType::ObjectMatview,
        ObjectType::ObjectFunction,
        ObjectType::ObjectProcedure,
        ObjectType::ObjectRoutine,
        ObjectType::ObjectAggregate,
        ObjectType::ObjectSchema,
        ObjectType::ObjectTrigger,
        ObjectType::ObjectRule,
    ]
    .iter()
    .any(|known| *known as i32 == kind)
}

/// `ANALYZE` without `false` is what lets EXPLAIN run its statement.
fn is_analyze(option: &DefElem) -> bool {
    let value = option.arg.as_deref();
    let off = match value.and_then(|v| v.node.as_ref()) {
        Some(NodeEnum::Integer(i)) => i.ival == 0,
        Some(NodeEnum::String(s)) => matches!(&*s.sval.to_ascii_lowercase(), "false" | "off"),
        _ => false,
    };
    option.defname == "analyze" && !off
}

fn is_temporary(table: &RangeVar) -> bool {
    table.relpersistence == "t" || table.schemaname.starts_with("pg_temp")
}

/// Triggers and rules have names of their own on every table.
fn on_table(name: &str, table: &RangeVar) -> Name {
    Name {
        name: format!("{name} on {}", table.relname),
        ..Name::table(table)
    }
}

fn path_of(s: &VariableSetStmt) -> Path {
    if s.kind != VariableSetKind::VarSetValue as i32 {
        return Path::Default;
    }
    let values: Option<Vec<_>> = s.args.iter().map(|n| text(n).map(str::to_owned)).collect();
    values.map_or(Path::Unknown, |all| Path::new(&all))
}

/// What tells functions with the same name apart. `None` if there is something unknown.
fn overload(parameters: &[Node], is_procedure: bool) -> Option<Overload> {
    let mut found = Overload::default();
    let is = |p: &FunctionParameter, mode: FunctionParameterMode| p.mode == mode as i32;
    for node in parameters {
        let Some(NodeEnum::FunctionParameter(p)) = &node.node else {
            return None;
        };
        let is_out = is(p, FunctionParameterMode::FuncParamOut);
        if is(p, FunctionParameterMode::FuncParamTable) {
            continue;
        }
        if !is_out {
            found.types.push(type_name(p.arg_type.as_ref()?)?);
        }
        found.variadic |= is(p, FunctionParameterMode::FuncParamVariadic);
        // Only CALL has a place for what comes out.
        if !is_out || is_procedure {
            found.names.push(p.name.clone());
            found.required += u32::from(p.defexpr.is_none());
        }
    }
    Some(found)
}

fn type_name(t: &TypeName) -> Option<String> {
    let mut parts: Vec<_> = t.names.iter().filter_map(text).collect();
    if parts.len() > 1 && !t.pct_type && matches!(parts[0], "pg_catalog" | "public") {
        parts.remove(0);
    }
    // PostgreSQL knows these under two names. The parser changes the others already.
    let name = match parts.as_slice() {
        [one] => match *one {
            "int2" => "smallint".into(),
            "int4" => "integer".into(),
            "int8" => "bigint".into(),
            "bool" => "boolean".into(),
            "decimal" => "numeric".into(),
            other => other.to_owned(),
        },
        [] => return None,
        several => several.join("."),
    };
    let reference = if t.pct_type { "%TYPE" } else { "" };
    let array = if t.array_bounds.is_empty() { "" } else { "[]" };
    Some(format!("{name}{reference}{array}"))
}
