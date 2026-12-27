//! Follows the statements of a module or function in their order, with the values that names
//! have at each place. Of branches every way counts.

use super::libraries::Db;
use super::modules::{Import, Module, Modules};
use super::solve::{Key, Project, Stage, State, Unit};
use super::source::File;
use super::value::{Entries, Id, Own, Ty, Value};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{
    self as ast, Alias, Expr, Operator, Parameters, Pattern, Stmt, StmtClassDef, StmtFunctionDef,
    StmtImport, StmtImportFrom, StmtTry, Suite,
};
use ruff_text_size::Ranged;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

/// Bodies of loops in loops are walked again only up to this depth.
const MAX_LOOPS: usize = 3;
/// Of an `if` with many `elif`, the ones that count in the ways after them.
const MAX_TESTS: usize = 8;

/// Bytes of text in all names that one function or module binds. Each of them can be a bit
/// longer than the last one.
const MAX_BOUND: usize = 256 * 1024 * 1024;

/// SQL that a function runs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Sql {
    pub owner: Option<usize>,
    pub text: String,
    pub lines: Vec<u32>,
    pub kind: Rc<str>,
    /// The program does not show the kind, but the binding of its source can confirm it.
    pub if_bound: bool,
    pub parameters: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Use {
    pub line: u32,
    pub owner: Option<usize>,
    pub kind: &'static str,
    /// The function that is used.
    pub func: Id,
}

/// What one walk finds. Owners are definitions of the file.
#[derive(Default)]
pub struct Found<'a> {
    pub given: BTreeMap<Key<'a>, Value>,
    pub read: HashSet<Key<'a>>,
    /// Something had no value yet.
    pub is_open: bool,
    pub uses: BTreeSet<Use>,
    pub sql: BTreeSet<Sql>,
    /// Line, owner, code and detail.
    pub findings: BTreeSet<(u32, Option<usize>, &'static str, String)>,
    /// Calls that nothing explains, by their line.
    pub unresolved: BTreeSet<(Option<usize>, u32, String)>,
    /// Calls of an object-relational mapper.
    pub mapped: BTreeSet<(Option<usize>, u32, String)>,
}

pub type Names<'a> = HashMap<&'a str, Value>;

pub struct Walker<'p, 'a> {
    pub project: &'p Project<'a>,
    pub state: &'p State<'a>,
    pub file: usize,
    pub source: &'a File<'a>,
    /// The definition that the code belongs to.
    pub owner: Option<usize>,
    pub home: Option<Id>,
    pub func: Option<Id>,
    pub found: Found<'a>,
    /// Names in the innermost function, class or module, as they are here.
    names: Names<'a>,
    /// Names and their values before each change.
    changes: Vec<(&'a str, Option<Value>)>,
    flow: Flow,
    /// What names ever were in each `try`, `with` and loop around the code. An exception or a
    /// `break` can come after any of these.
    kept: Vec<Names<'a>>,
    /// The innermost loop has a `break`, or a `break` or `continue`.
    breaks: bool,
    jumps: bool,
    /// Functions that a framework calls for the annotation.
    pub called: BTreeSet<Id>,
    pub in_alias: bool,
    /// Everything that the names of the function ever were, for inner functions.
    ever: Names<'a>,
    outer: Vec<Rc<Names<'a>>>,
    globals: HashSet<&'a str>,
    /// Names of the innermost scope whose annotation is an object.
    types: Names<'a>,
    in_class: Option<Id>,
    loops: usize,
    bound: usize,
    inner: Vec<(Id, Vec<Rc<Names<'a>>>)>,
    returns: Value,
    pub yields: Value,
}

/// Whether the code goes on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Flow {
    #[default]
    Always,
    /// Only when a `with` hides an exception.
    Perhaps,
    /// Nothing comes after a `return`.
    Never,
}

/// The names that one way through a branch changes.
pub struct Way<'a> {
    names: BTreeMap<&'a str, Option<Value>>,
    flow: Flow,
}

impl<'p, 'a> Walker<'p, 'a> {
    pub fn new(project: &'p Project<'a>, state: &'p State<'a>) -> Self {
        Self {
            project,
            state,
            file: 0,
            source: &project.files[0],
            owner: None,
            home: None,
            func: None,
            found: Found::default(),
            names: Names::new(),
            changes: Vec::new(),
            flow: Flow::Always,
            kept: Vec::new(),
            breaks: false,
            jumps: false,
            called: BTreeSet::new(),
            in_alias: false,
            ever: Names::new(),
            outer: Vec::new(),
            globals: HashSet::new(),
            types: Names::new(),
            in_class: None,
            loops: 0,
            bound: 0,
            inner: Vec::new(),
            returns: Value::default(),
            yields: Value::default(),
        }
    }

    pub fn run(mut self, unit: Unit) -> Found<'a> {
        match unit {
            Unit::Module(file) => {
                self.enter(file);
                self.block(&self.source.body);
                for (name, value) in std::mem::take(&mut self.names) {
                    self.give(Key::Global(file, name), value);
                }
            }
            Unit::Function(id) => {
                self.enter(self.project.index.funcs[id].file);
                self.owner = Some(self.project.index.funcs[id].definition);
                self.home = Some(id);
                self.inner.push((id, Vec::new()));
            }
        }
        while let Some((id, outer)) = self.inner.pop() {
            self.function(id, outer);
        }
        self.found
    }

    fn enter(&mut self, file: usize) {
        self.file = file;
        self.source = &self.project.files[file];
    }

    pub fn line(&self, node: &impl Ranged) -> u32 {
        self.source.line(node.range().start())
    }

    pub fn report(&mut self, code: &'static str, detail: String, line: u32) {
        self.found.findings.insert((line, self.owner, code, detail));
    }

    pub fn give(&mut self, key: Key<'a>, value: Value) {
        let known = self.found.given.entry(key).or_default();
        *known = std::mem::take(known).or(value);
    }

    /// What is not known yet stays empty. In the end it is unknown.
    pub fn read(&mut self, key: Key<'a>) -> Value {
        let value = self.known(key);
        self.settle(value)
    }

    /// The same, but nobody waits for it.
    pub fn known(&mut self, key: Key<'a>) -> Value {
        self.found.read.insert(key);
        self.state.get(key).cloned().unwrap_or_default()
    }

    /// Without `None`. When there is nothing else, the real value can still come.
    pub fn present(&mut self, value: &Value) -> Value {
        let some = value.some();
        if some.iter().all(|ty| *ty == Ty::None) && !self.state.is_complete() {
            return self.settle(Value::default());
        }
        some
    }

    pub fn settle(&mut self, value: Value) -> Value {
        if !value.is_empty() {
            return value;
        }
        self.found.is_open = true;
        match self.state.is_complete() {
            true => Value::unknown(),
            false => value,
        }
    }

    /// The value of something with an annotation.
    pub fn refine(&self, annotation: Value, value: Value) -> Value {
        let is_all = value.is_empty() && self.state.stage >= Stage::Annotations;
        match is_all && annotation.has_object() {
            true => annotation,
            false => refine(annotation, value),
        }
    }

    // ---- Names ---------------------------------------------------------------------------

    pub fn name(&self, name: &str) -> Option<&Value> {
        let outer = || self.outer.iter().rev().find_map(|names| names.get(name));
        self.names.get(name).or_else(outer)
    }

    pub fn bind(&mut self, name: &'a str, mut value: Value) {
        self.bound += value.text_length();
        if self.bound > MAX_BOUND {
            value = value.without_end();
        }
        if let Some(annotation) = self.types.get(name) {
            value = self.refine(annotation.clone(), value);
        }
        if self.globals.contains(name) {
            return self.give(Key::Global(self.file, name), value);
        }
        if let Some(home) = self.home {
            if self.project.index.funcs[home].shared.contains(name) {
                value = value.or(Value::unknown());
            }
            if self.project.index.funcs[home].has_inner {
                let ever = self.ever.entry(name).or_default();
                *ever = std::mem::take(ever).or(value.clone());
            }
        }
        self.set(name, Some(value));
    }

    fn set(&mut self, name: &'a str, value: Option<Value>) {
        if let (Some(kept), Some(value)) = (self.kept.last_mut(), &value) {
            let all = kept.entry(name).or_default();
            *all = std::mem::take(all).or(value.clone());
        }
        let before = match value {
            Some(value) => self.names.insert(name, value),
            None => self.names.remove(name),
        };
        self.changes.push((name, before));
    }

    fn give_names(&mut self, target: &'a Expr, value: Value) {
        match target {
            Expr::Name(name) => self.bind(&name.id, value),
            Expr::Starred(starred) => self.give_names(&starred.value, value.many()),
            Expr::Tuple(ast::ExprTuple { elts, .. }) | Expr::List(ast::ExprList { elts, .. }) => {
                let rest = elts.iter().position(Expr::is_starred_expr);
                let items = self.items(&value);
                for (at, target) in elts.iter().enumerate() {
                    let exact = |ty: &Ty| match ty {
                        Ty::Tuple(all) if rest.is_none() && all.len() == elts.len() => {
                            all[at].clone()
                        }
                        _ => items.clone(),
                    };
                    let value = value.each(exact);
                    self.give_names(target, value);
                }
            }
            Expr::Attribute(attribute) => {
                let object = self.eval(&attribute.value);
                let line = self.line(&attribute.attr);
                self.give_attribute(&object, &attribute.attr, value, line);
            }
            Expr::Subscript(subscript) => {
                let key = self.eval(&subscript.slice);
                let mut entries = Entries::default();
                match self.constant(&key) {
                    Some(key) => drop(entries.named.insert(key.into(), value.clone())),
                    None => entries.rest = value.clone(),
                }
                self.extend(&subscript.value, &value, Some(entries));
            }
            _ => {}
        }
    }

    pub fn give_attribute(&mut self, object: &Value, name: &'a str, value: Value, line: u32) {
        for ty in object.iter() {
            match ty {
                Ty::Instance(class, _) | Ty::Class(class, _) => {
                    self.set_property(*class, name, line);
                    let value = value.seen_from(None);
                    self.give(Key::Field(*class, name), value);
                }
                Ty::Module(module) => {
                    if let Some(file) = self.project.modules.file(module) {
                        self.give(Key::Global(file, name), value.clone());
                    }
                }
                _ => {}
            }
        }
    }

    /// `container.append(value)` and `container[key] = value`, where `entries` has the key.
    pub fn extend(&mut self, container: &'a Expr, value: &Value, entries: Option<Entries>) {
        let more = |known: &Value| {
            let one = |ty: &Ty| match (ty, &entries) {
                (Ty::Tuple(all), _) => {
                    let all = all.iter().cloned().fold(value.clone(), Value::or);
                    all.many()
                }
                (Ty::Many(all), _) => (**all).clone().or(value.clone()).many(),
                (Ty::Map(known), Some(more)) => {
                    let mut all = (**known).clone();
                    for (key, value) in &more.named {
                        let old = all.named.entry(key.clone()).or_default();
                        *old = std::mem::take(old).or(value.clone());
                    }
                    all.rest = all.rest.or(more.rest.clone());
                    Value::entries(all)
                }
                (other, _) => other.clone().into(),
            };
            known.each(one)
        };
        match container {
            Expr::Name(name) if self.names.contains_key(name.id.as_str()) => {
                let known = more(&self.names[name.id.as_str()]);
                self.bind(&name.id, known);
            }
            Expr::Name(name) if self.name(&name.id).is_none() => {
                let key = Key::Global(self.file, name.id.as_str());
                let known = more(&self.read(key));
                self.give(key, known);
            }
            Expr::Attribute(attribute) => {
                let object = self.eval(&attribute.value);
                if attribute.attr == *"__dict__" {
                    return self.forget_attributes(&object);
                }
                let line = self.line(&attribute.attr);
                for ty in object.iter() {
                    if let Ty::Instance(class, _) | Ty::Class(class, _) = ty {
                        let known = self.attribute(&ty.clone().into(), &attribute.attr, line);
                        let is_container =
                            |ty: &&Ty| matches!(ty, Ty::Tuple(_) | Ty::Many(_) | Ty::Map(_));
                        let known: Value = known.iter().filter(is_container).cloned().collect();
                        let key = Key::Field(*class, attribute.attr.as_str());
                        self.give(key, more(&known));
                    }
                }
            }
            _ => drop(self.eval(container)),
        }
    }

    // ---- Branches ------------------------------------------------------------------------

    /// Go one way and come back.
    pub fn way(&mut self, walk: impl FnOnce(&mut Self)) -> Way<'a> {
        let mark = self.changes.len();
        let before = self.flow;
        walk(self);
        let mut names = BTreeMap::new();
        for (name, before) in self.changes.split_off(mark).into_iter().rev() {
            let now = match before {
                Some(value) => self.names.insert(name, value),
                None => self.names.remove(name),
            };
            // The first one of these is the last value.
            names.entry(name).or_insert(now);
        }
        let flow = std::mem::replace(&mut self.flow, before);
        Way { names, flow }
    }

    /// Go on after all ways. Unless one of them is always taken, nothing may have happened.
    pub fn meet(&mut self, ways: Vec<Way<'a>>, is_complete: bool) {
        let flow = ways.iter().map(|way| way.flow).min();
        if let Some(flow) = flow.filter(|_| is_complete) {
            self.flow = flow;
            if flow == Flow::Never {
                return;
            }
        }
        let live = ways.into_iter().filter(|way| way.flow != Flow::Never);
        let mut count = usize::from(!is_complete);
        let mut names: BTreeMap<&str, (usize, Value)> = BTreeMap::new();
        for way in live {
            count += 1;
            for (name, value) in way.names {
                let known = names.entry(name).or_default();
                known.0 += 1;
                let value = value.unwrap_or_default();
                known.1 = std::mem::take(&mut known.1).or(value);
            }
        }
        for (name, (changed, value)) in names {
            let before = self.names.get(name).filter(|_| changed < count);
            let value = before.cloned().unwrap_or_default().or(value);
            self.set(name, Some(value));
        }
    }

    /// All values that names get on the way, also where it ends early.
    fn keep(&mut self, walk: impl FnOnce(&mut Self)) -> Names<'a> {
        self.kept.push(Names::new());
        walk(self);
        let kept = self.kept.pop().unwrap_or_default();
        if let Some(outer) = self.kept.last_mut() {
            for (name, value) in &kept {
                let all = outer.entry(name).or_default();
                *all = std::mem::take(all).or(value.clone());
            }
        }
        kept
    }

    /// `body` runs any number of times, and then `last` unless there is a `break`.
    fn looped(&mut self, body: &'a Suite, last: &'a Suite, mut start: impl FnMut(&mut Self)) {
        let outer = (self.breaks, self.jumps);
        (self.breaks, self.jumps) = (false, false);
        self.loops += 1;
        if self.loops > MAX_LOOPS {
            let mut assigned = Assigned::default();
            assigned.visit_body(body);
            for name in assigned.names {
                if let Some(value) = self.names.get(name).cloned() {
                    self.widen(name, value);
                }
            }
        }
        for pass in 0..3 {
            let mut ways = Vec::new();
            let mut kept = self.keep(|walker| {
                ways.push(walker.way(|walker| {
                    start(walker);
                    walker.block(body);
                }));
            });
            if !self.jumps {
                kept.clear();
            }
            let names: BTreeSet<_> = ways[0].names.keys().chain(kept.keys()).copied().collect();
            let before: Vec<_> = names.iter().map(|n| self.names.get(n).cloned()).collect();
            self.meet(ways, false);
            self.apply(&kept);
            let mut grown: Vec<_> = names.into_iter().zip(before).collect();
            // Names that only exist in the body start anew each time.
            grown.retain(|(name, before)| {
                before.is_some() && self.names.get(name) != before.as_ref()
            });
            if grown.is_empty() || self.loops > MAX_LOOPS {
                break;
            }
            if pass == 1 {
                for (name, _) in grown {
                    let value = self.names[name].clone();
                    self.widen(name, value);
                }
            }
        }
        self.loops -= 1;
        let breaks = self.breaks;
        (self.breaks, self.jumps) = outer;
        match breaks {
            true => {
                let way = self.way(|walker| walker.block(last));
                self.meet(vec![way], false);
            }
            false => self.block(last),
        }
    }

    /// The value changes each time.
    fn widen(&mut self, name: &'a str, mut value: Value) {
        let has_text = value
            .iter()
            .any(|ty| matches!(ty, Ty::Text(_) | Ty::Statement(_)));
        match has_text {
            true => value = value.without_end(),
            false => value.add(Ty::Unknown),
        }
        self.bind(name, value);
    }

    fn try_block(&mut self, node: &'a StmtTry) {
        let mut ways = Vec::new();
        let seen = self.keep(|walker| {
            ways.push(walker.way(|walker| {
                walker.block(&node.body);
                walker.block(&node.orelse);
            }));
        });
        let raised = self.keep(|walker| {
            for handler in &node.handlers {
                let ast::ExceptHandler::ExceptHandler(handler) = handler;
                ways.push(walker.way(|walker| {
                    walker.apply(&seen);
                    let class = handler.type_.as_ref().map(|class| walker.eval(class));
                    if let Some(name) = &handler.name {
                        // Any other error can be derived from the one that is named.
                        let value = walker.objects(&class.unwrap_or(Value::unknown()));
                        walker.bind(
                            name,
                            value.each(|ty| match ty {
                                Ty::Other => Value::unknown(),
                                known => known.clone().into(),
                            }),
                        );
                    }
                    walker.block(&handler.body);
                }));
            }
        });
        self.meet(ways, true);
        if node.finalbody.is_empty() {
            return;
        }
        // It runs after a `return` or an exception too, but then nothing comes after it.
        let flow = std::mem::take(&mut self.flow);
        let names = seen.keys().chain(raised.keys()).copied();
        let live: BTreeMap<_, _> = names.map(|n| (n, self.names.get(n).cloned())).collect();
        self.apply(&seen);
        self.apply(&raised);
        let mark = self.changes.len();
        self.block(&node.finalbody);
        let changed: HashSet<_> = self.changes[mark..].iter().map(|(name, _)| *name).collect();
        for (name, value) in live {
            if !changed.contains(name) {
                self.set(name, value);
            }
        }
        self.flow = self.flow.max(flow);
    }

    fn with_block(&mut self, node: &'a ast::StmtWith) {
        let mut can_hide = false;
        for item in &node.items {
            let context = self.eval(&item.context_expr);
            can_hide |= context.iter().any(can_hide_exceptions);
            let line = self.line(&item.context_expr);
            let value = self.enter_context(&context, line);
            if let Some(target) = &item.optional_vars {
                self.give_names(target, value);
            }
        }
        let mark = self.changes.len();
        let mut kept = self.keep(|walker| walker.block(&node.body));
        if can_hide {
            // The first change has the value from before.
            let mut seen = HashSet::new();
            for (name, before) in &self.changes[mark..] {
                if let (true, Some(before)) = (seen.insert(*name), before) {
                    let all = kept.entry(name).or_default();
                    *all = std::mem::take(all).or(before.clone());
                }
            }
            self.apply(&kept);
        }
        // Nobody sees whether the object hides exceptions.
        self.flow = self.flow.min(Flow::Perhaps);
    }

    fn apply(&mut self, seen: &Names<'a>) {
        let mut all: Vec<_> = seen.iter().collect();
        all.sort_by_key(|(name, _)| **name);
        for (name, value) in all {
            let known = self.names.get(name).cloned().unwrap_or_default();
            self.set(name, Some(known.or(value.clone())));
        }
    }

    // ---- Statements ----------------------------------------------------------------------

    fn block(&mut self, body: &'a [Stmt]) {
        for stmt in body {
            if self.flow == Flow::Never {
                return;
            }
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::Expr(node) => drop(self.eval(&node.value)),
            Stmt::Assign(node) => {
                let value = self.eval(&node.value);
                for target in &node.targets {
                    self.give_names(target, value.clone());
                }
            }
            Stmt::AnnAssign(node) => {
                self.declare(&node.target, &node.annotation);
                let value = match &node.value {
                    // It can have a dependency too.
                    Some(value) if self.in_class.is_some() && value.is_call_expr() => {
                        self.typed(Some(&node.annotation), Some(value))
                    }
                    Some(value) => {
                        let annotation = self.annotation(&node.annotation);
                        let value = self.eval(value);
                        self.refine(annotation, value)
                    }
                    // Fields of a class are given to its constructor.
                    None if self.in_class.is_some() => self.typed(Some(&node.annotation), None),
                    None => self.annotation(&node.annotation),
                };
                self.give_names(&node.target, value);
            }
            Stmt::AugAssign(node) => {
                let old = self.eval(&node.target);
                let new = self.eval(&node.value);
                let value = self.operate(&old, node.op, &new);
                self.give_names(&node.target, value);
            }
            Stmt::Return(node) => {
                let value = node.value.as_ref().map(|value| self.eval(value));
                let value = value.unwrap_or(Ty::None.into());
                self.returns = std::mem::take(&mut self.returns).or(value);
                self.flow = Flow::Never;
            }
            Stmt::Raise(node) => {
                for part in node.exc.iter().chain(&node.cause) {
                    self.eval(part);
                }
                self.flow = Flow::Never;
            }
            Stmt::If(node) => self.if_block(node),
            Stmt::For(node) => {
                let all = self.eval(&node.iter);
                let line = self.line(&*node.iter);
                let item = self.iterate(&all, line);
                self.looped(&node.body, &node.orelse, |walker| {
                    walker.give_names(&node.target, item.clone())
                });
            }
            Stmt::While(node) => {
                self.looped(&node.body, &node.orelse, |walker| {
                    walker.eval(&node.test);
                    walker.narrow(&node.test, true);
                });
                self.eval(&node.test);
            }
            Stmt::With(node) => self.with_block(node),
            Stmt::Try(node) => self.try_block(node),
            Stmt::Match(node) => self.match_block(node),
            Stmt::Assert(node) => {
                self.eval(&node.test);
                self.narrow(&node.test, true);
                if let Some(message) = &node.msg {
                    self.eval(message);
                }
            }
            Stmt::Delete(node) => {
                for target in &node.targets {
                    match target {
                        Expr::Name(name) => self.set(&name.id, None),
                        _ => drop(self.eval(target)),
                    }
                }
            }
            Stmt::Global(node) => {
                self.globals
                    .extend(node.names.iter().map(|name| name.as_str()));
            }
            Stmt::TypeAlias(node) => {
                let value = self.alias(|walker| walker.annotation(&node.value));
                self.give_names(&node.name, value);
            }
            Stmt::Import(node) => self.import(node),
            Stmt::ImportFrom(node) => self.import_from(node),
            Stmt::FunctionDef(node) => self.define(node),
            Stmt::ClassDef(node) => self.class(node),
            Stmt::Break(_) | Stmt::Continue(_) => {
                self.breaks |= stmt.is_break_stmt();
                self.jumps = true;
                self.flow = Flow::Never;
            }
            Stmt::Nonlocal(_) | Stmt::Pass(_) | Stmt::IpyEscapeCommand(_) => {}
        }
    }

    /// The name or attribute has a type, whatever code gives to it.
    fn declare(&mut self, target: &'a Expr, annotation: &'a Expr) {
        let called = self.called.clone();
        let value = self.annotation(annotation);
        self.called = called;
        match target {
            Expr::Name(name) => {
                if let Some(class) = self.in_class {
                    self.give(Key::Type(class, &name.id), value.clone());
                } else if self.func.is_none() {
                    self.give(Key::GlobalType(self.file, &name.id), value.clone());
                }
                self.keep_type(&name.id, value);
            }
            Expr::Attribute(node) => {
                for ty in self.eval(&node.value).iter() {
                    if let Ty::Instance(class, _) = ty {
                        self.give(Key::Type(*class, &node.attr), value.clone());
                    }
                }
            }
            _ => {}
        }
    }

    fn keep_type(&mut self, name: &'a str, annotation: Value) {
        match annotation.has_object() {
            true => drop(self.types.insert(name, annotation)),
            false => drop(self.types.remove(name)),
        }
    }

    fn if_block(&mut self, node: &'a ast::StmtIf) {
        self.eval(&node.test);
        let mut ways = vec![self.way(|walker| {
            walker.narrow(&node.test, true);
            walker.block(&node.body);
        })];
        // Tests that were not true before a clause.
        let mut failed = vec![&*node.test];
        let mut is_complete = false;
        for clause in &node.elif_else_clauses {
            if let Some(test) = &clause.test {
                self.eval(test);
            }
            is_complete |= clause.test.is_none();
            ways.push(self.way(|walker| {
                failed.iter().for_each(|test| walker.narrow(test, false));
                if let Some(test) = &clause.test {
                    walker.narrow(test, true);
                }
                walker.block(&clause.body);
            }));
            failed.extend(clause.test.iter().filter(|_| ways.len() < MAX_TESTS));
        }
        if !is_complete {
            // `if x is None: x = X()`
            let given = missing(&node.test).filter(|_| failed.len() == 1);
            let given = given.and_then(|name| Some((name, ways[0].names.get(name)?.clone()?)));
            ways.push(self.way(|walker| {
                failed.iter().for_each(|test| walker.narrow(test, false));
                if let Some((name, given)) = given {
                    if let Some(value) = walker.names.get(name).cloned() {
                        walker.set(name, Some(or_else(value, &given)));
                    }
                }
            }));
        }
        self.meet(ways, true);
    }

    /// The name has only values for which the test is true, or not. Where
    /// `isinstance(name, Class)` is true, it has that type.
    pub fn narrow(&mut self, test: &'a Expr, is_true: bool) {
        match test {
            Expr::UnaryOp(node) if node.op == ast::UnaryOp::Not => {
                self.narrow(&node.operand, !is_true);
            }
            Expr::BoolOp(node) if (node.op == ast::BoolOp::And) == is_true => {
                let values = node.values.iter();
                values.for_each(|value| self.narrow(value, is_true));
            }
            Expr::Name(name) => {
                let Some(value) = self.names.get(name.id.as_str()) else {
                    return;
                };
                let fits = |ty: &&Ty| ty.is_true().is_none_or(|is| is == is_true);
                let fitting: Value = value.iter().filter(fits).cloned().collect();
                // Otherwise something that nobody sees has changed it.
                if !fitting.is_empty() && fitting != *value {
                    self.set(&name.id, Some(fitting));
                }
            }
            Expr::Call(call) if is_true => {
                let is_test = matches!(&*call.func, Expr::Name(name) if name.id == "isinstance");
                let [Expr::Name(name), class] = &*call.arguments.args else {
                    return;
                };
                if !is_test {
                    return;
                }
                let is_open = |ty: &Ty| *ty == Ty::None || ty.is_foreign();
                let value = self.name(&name.id).cloned().unwrap_or_default();
                let class = self.eval(class);
                let objects = self.objects(&class);
                let is_object = |ty: &Ty| matches!(ty, Ty::Instance(..));
                if value.iter().any(Ty::is_foreign) || value.iter().all(is_open) {
                    self.bind(&name.id, objects);
                } else if objects.iter().all(is_object) && value.iter().any(is_object) {
                    self.bind(&name.id, value.only(is_object));
                }
            }
            _ => {}
        }
    }

    /// Objects of a class, or of one in a tuple.
    fn objects(&mut self, class: &Value) -> Value {
        let classes = class.each(|ty| match ty {
            Ty::Tuple(all) => all.iter().cloned().fold(Value::default(), Value::or),
            other => other.clone().into(),
        });
        self.meaning(&classes)
    }

    fn match_block(&mut self, node: &'a ast::StmtMatch) {
        let subject = self.eval(&node.subject);
        let mut ways = Vec::new();
        let mut is_complete = false;
        for case in &node.cases {
            is_complete |= case.guard.is_none() && case.pattern.is_irrefutable();
            ways.push(self.way(|walker| {
                walker.pattern(&case.pattern, &subject);
                if let Some(guard) = &case.guard {
                    walker.eval(guard);
                }
                walker.block(&case.body);
            }));
        }
        self.meet(ways, is_complete);
    }

    fn pattern(&mut self, pattern: &'a Pattern, subject: &Value) {
        let unknown = Value::unknown();
        match pattern {
            Pattern::MatchAs(node) => {
                let mut value = subject.clone();
                if let Some(inner) = &node.pattern {
                    self.pattern(inner, subject);
                    if let Pattern::MatchClass(class) = &**inner {
                        let class = self.eval(&class.cls);
                        value = self.meaning(&class);
                    }
                }
                if let Some(name) = &node.name {
                    self.bind(name, value);
                }
            }
            Pattern::MatchStar(node) => {
                if let Some(name) = &node.name {
                    self.bind(name, unknown);
                }
            }
            Pattern::MatchSequence(node) => {
                node.patterns.iter().for_each(|p| self.pattern(p, &unknown));
            }
            Pattern::MatchMapping(node) => {
                for (_, inner) in node.key_pattern_pairs() {
                    self.pattern(inner, &unknown);
                }
                if let Some(name) = node.rest() {
                    self.bind(name, unknown);
                }
            }
            Pattern::MatchClass(node) => {
                for inner in &node.arguments.items {
                    self.pattern(inner.pattern(), &unknown);
                }
            }
            Pattern::MatchOr(node) => {
                node.patterns.iter().for_each(|p| self.pattern(p, subject));
            }
            Pattern::MatchValue(_) | Pattern::MatchSingleton(_) => {}
        }
    }

    fn import(&mut self, node: &'a StmtImport) {
        for Alias { name, asname, .. } in &node.names {
            let found = self.project.import(self.file, 0, name);
            if let Some(alias) = asname {
                let value = self.imported(found, name, 0);
                self.bind(alias, value);
                continue;
            }
            let top = name.split('.').next().unwrap_or_default();
            let depth = name.split('.').count() - 1;
            let value = match found {
                // Another part of the package can be there.
                Import::Missing if depth > 0 => {
                    let found = self.project.import(self.file, 0, top);
                    self.imported(found, top, 0)
                }
                found => self.imported(found, top, depth),
            };
            self.bind(top, value);
        }
    }

    /// `outer` leads from the module to the package that gets a name.
    pub fn imported(&self, import: Import, name: &str, outer: usize) -> Value {
        let outer = |module: &Module| Modules::outer(module, outer);
        let all = |all: &[Module]| all.iter().map(outer).collect::<Vec<_>>().into();
        match &import {
            Import::Found(module) => Ty::Module(outer(module)),
            Import::Missing => Ty::Lost(name.into()),
            Import::Several(modules) => Ty::Import(all(modules), "".into()),
            Import::Maybe(modules) => Ty::Import(all(modules), name.into()),
            Import::Library => Ty::External(name.into()),
        }
        .into()
    }

    fn import_from(&mut self, node: &'a StmtImportFrom) {
        let name = node.module.as_ref().map_or("", |name| name.as_str());
        if name == "__future__" {
            return;
        }
        let found = self.project.import(self.file, node.level, name);
        let from = self.imported(found, name, 0);
        for Alias { name, asname, .. } in &node.names {
            if name != "*" {
                let line = self.line(node);
                let value = match self.part_of_itself(&from, name) {
                    Some(part) => Ty::Module(part).into(),
                    None => self.attribute(&from, name, line),
                };
                self.bind(asname.as_ref().unwrap_or(name), value);
            }
        }
    }

    /// `from . import name` in `__init__.py` means the file with this name. The name in the file
    /// itself is only what this import gives it.
    fn part_of_itself(&self, from: &Value, name: &str) -> Option<Module> {
        let modules = &self.project.modules;
        from.iter().find_map(|ty| match ty {
            Ty::Module(module) if modules.file(module) == Some(self.file) => {
                modules.child(module, name)
            }
            _ => None,
        })
    }

    // ---- Functions and classes -----------------------------------------------------------

    fn define(&mut self, node: &'a StmtFunctionDef) {
        let id = self.project.index.func_at[&(self.file, node.range.start())];
        let func = &self.project.index.funcs[id];
        for decorator in &node.decorator_list {
            let line = self.line(&decorator.expression);
            // A call of the function also runs what the decorator puts around it.
            let used = match &decorator.expression {
                Expr::Call(call) => {
                    self.eval(&decorator.expression);
                    self.callee(&call.func)
                }
                name => self.callee(name),
            };
            let owner = self.owner.replace(func.definition);
            for ty in used.iter() {
                if let Ty::Function(id) | Ty::Method(id, _) = ty {
                    self.refer(*id, "CALLS", line);
                }
            }
            self.owner = owner;
        }
        if self.home.is_some() {
            self.inner.push((id, Vec::new()));
        }
        self.bind(&node.name, Ty::Function(id).into());
    }

    fn class(&mut self, node: &'a StmtClassDef) {
        let id = self.project.index.class_at[&(self.file, node.range.start())];
        for decorator in &node.decorator_list {
            self.eval(&decorator.expression);
        }
        let mut bases = Vec::new();
        for base in node.bases() {
            let value = self.eval(base);
            // `Base[T]` with a library class is that class.
            bases.push(value.each(|ty| match ty {
                Ty::Alias(..) => Value::other(),
                other => other.clone().into(),
            }));
        }
        for keyword in node.keywords() {
            self.eval(&keyword.value);
        }
        self.give(Key::Bases(id), Value::tuple(bases));

        let around = self.home.map(|_| Rc::new(self.ever.clone()));
        let outer = self.outer.len();
        self.outer.extend(around);
        let names = std::mem::take(&mut self.names);
        let changes = std::mem::take(&mut self.changes);
        let kept = std::mem::take(&mut self.kept);
        let types = std::mem::take(&mut self.types);
        let flow = self.flow;
        let in_class = self.in_class.replace(id);
        self.block(&node.body);
        self.in_class = in_class;
        self.changes = changes;
        self.kept = kept;
        self.types = types;
        self.flow = flow;
        let own = std::mem::replace(&mut self.names, names);
        self.outer.truncate(outer);
        let methods = &self.project.index.classes[id].methods;
        for (name, value) in own {
            if !methods.contains_key(name) {
                self.give(Key::Attribute(id, name), value);
            }
        }
        self.bind(&node.name, Ty::Class(id, Own::Exact).into());
    }

    fn function(&mut self, id: Id, outer: Vec<Rc<Names<'a>>>) {
        let func = &self.project.index.funcs[id];
        self.names = Names::new();
        self.ever = Names::new();
        self.changes.clear();
        self.globals.clear();
        self.types.clear();
        self.outer = outer;
        self.func = Some(id);
        self.flow = Flow::Always;
        self.kept.clear();
        self.returns = Value::default();
        self.yields = Value::default();
        let known = self.inner.len();
        self.parameters(id, &func.node.parameters);
        self.block(&func.node.body);
        if self.flow == Flow::Always {
            self.returns = std::mem::take(&mut self.returns).or(Ty::None.into());
        }
        let ever = Rc::new(std::mem::take(&mut self.ever));
        for (_, outer) in &mut self.inner[known..] {
            outer.extend(self.outer.iter().cloned());
            outer.push(ever.clone());
        }

        let is_context = func.is_decorated(&["contextmanager", "asynccontextmanager"]);
        let is_known = |name: &str| {
            const KNOWN: [&str; 16] = [
                "abstractmethod",
                "asynccontextmanager",
                "cache",
                "cached_property",
                "classmethod",
                "contextmanager",
                "final",
                "getter",
                "lru_cache",
                "overload",
                "override",
                "property",
                "setter",
                "staticmethod",
                "wraps",
                "fixture",
            ];
            KNOWN.contains(&name)
        };
        let mut value = match func.is_generator {
            true => std::mem::take(&mut self.yields),
            false => std::mem::take(&mut self.returns),
        };
        self.found.is_open |= value.is_empty();
        if value.is_empty() && self.state.is_complete() {
            // It never returns, or yields nothing. A method can have a body
            // in a class that is not here.
            value = match func.class.is_some() && func.is_stub() {
                true => Value::unknown(),
                false => Ty::None.into(),
            };
        }
        if !func.decorators().all(is_known) {
            value = Value::unknown();
        }
        if func.is_generator {
            value = value.many();
        }
        if let Some(annotation) = &func.node.returns {
            let annotation = self.annotation(annotation);
            value = self.refine(annotation, value);
        }
        if is_context {
            let line = self.line(&func.node.name);
            value = self.iterate(&value, line).context();
        }
        self.give(Key::Return(id), value);
    }

    fn parameters(&mut self, id: Id, parameters: &'a Parameters) {
        let func = &self.project.index.funcs[id];
        let is_static = func.is_decorated(&["staticmethod"]);
        let class_first = ["__new__", "__init_subclass__", "__class_getitem__"];
        let of_class =
            func.is_decorated(&["classmethod"]) || class_first.contains(&func.node.name.as_str());
        let mut class = func.class.filter(|_| !is_static);
        let all = parameters.posonlyargs.iter().chain(&parameters.args);
        for parameter in all.chain(&parameters.kwonlyargs) {
            if let Some(class) = class.take() {
                let value = match of_class {
                    true => Ty::Class(class, Own::Yes),
                    false => Ty::Instance(class, Own::Yes),
                };
                self.bind(parameter.name(), value.into());
                continue;
            }
            // It belongs to the function, since frameworks give it a meaning there.
            let mut value = self.typed(parameter.annotation(), parameter.default());
            match value.is_vague() {
                true => value = self.given(id, parameter.name(), value),
                false => self.keep_type(parameter.name(), value.clone()),
            }
            self.bind(parameter.name(), value);
        }
        for (rest, is_map) in [(&parameters.vararg, false), (&parameters.kwarg, true)] {
            if let Some(parameter) = rest {
                let value = match parameter.annotation() {
                    Some(annotation) => self.annotation(annotation),
                    None => Value::unknown(),
                };
                let value = if is_map { value.map() } else { value.many() };
                self.bind(&parameter.name, value);
            }
        }
    }

    /// A parameter without a known type. `own` has its default.
    fn given(&mut self, id: Id, name: &'a str, own: Value) -> Value {
        let given = self.known(Key::Parameter(id, name));
        let is_called = !self.known(Key::Called(id)).is_empty();
        let all = own.clone().or(given.clone());
        // Nobody can tell which caller a text comes from.
        if given.is_vague() || own.iter().any(|ty| matches!(ty, Ty::Text(_))) {
            return all;
        }
        let known = all.only(|ty| !ty.is_vague());
        // An object shows the type to all callers that nobody sees.
        if known.has_object() {
            return known;
        }
        if !self.state.is_complete() {
            self.found.is_open = true;
            return known;
        }
        let is_none = is_called && !known.is_empty() && known.iter().all(|ty| *ty == Ty::None);
        match is_none {
            true => known,
            false => all.or(Value::unknown()),
        }
    }

    /// The body belongs to the code around it.
    pub fn lambda(&mut self, node: &'a ast::ExprLambda) -> Value {
        let mut value = Value::default();
        let kept = std::mem::take(&mut self.kept);
        self.way(|walker| {
            for parameter in node.parameters.iter().flat_map(|p| p.iter()) {
                if let Some(default) = parameter.default() {
                    walker.eval(default);
                }
                walker.set(parameter.name(), Some(Value::unknown()));
            }
            value = walker.eval(&node.body);
        });
        self.kept = kept;
        value.lambda()
    }

    /// The elements of a comprehension, which has names of its own.
    pub fn comprehension(
        &mut self,
        generators: &'a [ast::Comprehension],
        element: impl FnOnce(&mut Self) -> Value,
    ) -> Value {
        let mut value = Value::default();
        let kept = std::mem::take(&mut self.kept);
        self.way(|walker| {
            for generator in generators {
                let all = walker.eval(&generator.iter);
                let line = walker.line(&generator.iter);
                let item = walker.iterate(&all, line);
                walker.give_names(&generator.target, item);
                generator
                    .ifs
                    .iter()
                    .for_each(|test| drop(walker.eval(test)));
            }
            value = element(walker);
        });
        self.kept = kept;
        value
    }

    /// Whether the name is one of the innermost scope, and the code there runs only once.
    pub fn is_straight(&self, name: &str) -> bool {
        self.loops == 0 && self.names.contains_key(name)
    }

    pub fn operate(&mut self, left: &Value, op: Operator, right: &Value) -> Value {
        match op {
            Operator::Add => super::strings::add(left, right),
            Operator::Mod => super::strings::percent(left, right),
            Operator::BitOr => {
                let is_type =
                    |ty: &Ty| matches!(ty, Ty::Class(..) | Ty::External(_) | Ty::Alias(..));
                match left.iter().any(is_type) || right.iter().any(is_type) {
                    true => self.alias(|w| w.meaning(left).or(w.meaning(right))),
                    false => self.operate(left, Operator::BitAnd, right),
                }
            }
            // `a | b` of dictionaries, `[a] * 3`
            _ => {
                let is_container = |ty: &Ty| matches!(ty, Ty::Tuple(_) | Ty::Many(_) | Ty::Map(_));
                let all = left.only(is_container).or(right.only(is_container));
                match all.is_empty() {
                    true => super::strings::other(left, right),
                    false => all,
                }
            }
        }
    }
}

/// Whether a `with` can go on after an exception in its body.
fn can_hide_exceptions(context: &Ty) -> bool {
    match context {
        Ty::Db(Db::Transaction(_)) => true,
        Ty::Db(_) => false,
        Ty::External(path) => &**path != "builtins.open()",
        _ => true,
    }
}

/// The value is more exact than its annotation, but only where it is known. An object of a
/// library can be of any class.
fn refine(annotation: Value, value: Value) -> Value {
    if value.is_empty() {
        return value;
    }
    if annotation.is_vague() {
        return match value.iter().any(Ty::is_vague) {
            true => annotation.or(value),
            false => value,
        };
    }
    let has_object = annotation.has_object();
    let is_open = |ty: &Ty| ty.is_vague() || (has_object && ty.is_foreign());
    let is_known = value.iter().any(|ty| !is_open(ty) && *ty != Ty::None);
    if value.iter().any(is_open) || !is_known {
        let keeps = |ty: &Ty| !is_open(ty) && !ty.is_object() && *ty != Ty::None;
        return annotation.or(value.only(keeps));
    }
    if !has_object {
        return value;
    }
    value.each(|ty| refine_container(&annotation, ty))
}

/// The annotation says what an empty container gets, and what unknown elements are.
fn refine_container(annotation: &Value, ty: &Ty) -> Value {
    let element = annotation.iter().find_map(|a| match (a, ty) {
        (Ty::Many(inner), Ty::Many(_) | Ty::Tuple(_)) => Some((**inner).clone()),
        (Ty::Map(entries), Ty::Map(_)) => Some(entries.all()),
        _ => None,
    });
    let with = |value: &Value| match &element {
        Some(element) => refine(element.clone(), value.clone()),
        None => value.clone(),
    };
    match ty {
        Ty::Many(inner) => with(inner).many(),
        Ty::Tuple(all) if all.is_empty() => {
            let ty = Value::from(ty.clone());
            element.map_or(ty.clone(), |element| ty.or(element.many()))
        }
        Ty::Tuple(all) => Value::tuple(all.iter().map(with).collect()),
        Ty::Map(entries) => {
            let named = entries.named.iter();
            let is_empty = entries.named.is_empty() && entries.rest.is_empty();
            Value::entries(Entries {
                named: named.map(|(key, v)| (key.clone(), with(v))).collect(),
                rest: match &element {
                    Some(element) if is_empty => element.clone(),
                    _ => with(&entries.rest),
                },
            })
        }
        other => other.clone().into(),
    }
}

/// The name that is `None` or empty when the test is true.
fn missing(test: &Expr) -> Option<&str> {
    let is_none = |ops: &[ast::CmpOp]| matches!(ops, [ast::CmpOp::Is | ast::CmpOp::Eq]);
    let part = match test {
        Expr::UnaryOp(node) if node.op == ast::UnaryOp::Not => &node.operand,
        Expr::Compare(node) if is_none(&node.ops) && node.operands[1].is_none_literal_expr() => {
            &node.operands[0]
        }
        _ => return None,
    };
    part.as_name_expr().map(|name| name.id.as_str())
}

/// `value or other`. An object that stands in for a missing one shows the type of both.
pub fn or_else(value: Value, other: &Value) -> Value {
    let is_shown = other.iter().any(Ty::is_object) && !other.iter().any(Ty::is_vague);
    value.only(|ty| *ty != Ty::None && !(is_shown && ty.is_foreign()))
}

/// Names that code assigns.
#[derive(Default)]
struct Assigned<'a> {
    names: BTreeSet<&'a str>,
}

impl<'a> Visitor<'a> for Assigned<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if !matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
            visitor::walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(name) if !name.ctx.is_load() => drop(self.names.insert(&name.id)),
            _ => visitor::walk_expr(self, expr),
        }
    }
}
