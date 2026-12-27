//! All functions and classes of the project, before any of them is understood.

use super::source::File;
use super::value::Id;
use nex_core::fingerprint::Fingerprint;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{
    Decorator, ExceptHandler, Expr, Pattern, Stmt, StmtClassDef, StmtFunctionDef,
};
use ruff_text_size::{Ranged, TextSize};
use std::collections::{HashMap, HashSet};

pub struct Func<'a> {
    pub node: &'a StmtFunctionDef,
    pub file: usize,
    /// Of a method.
    pub class: Option<Id>,
    /// The function that contains it, or itself. Code of inner functions belongs to that one.
    pub home: Id,
    /// Index of the definition of `home` in the file.
    pub definition: usize,
    pub is_generator: bool,
    pub has_inner: bool,
    /// Names that inner functions assign.
    pub shared: HashSet<&'a str>,
}

impl<'a> Func<'a> {
    pub fn is_decorated(&self, names: &[&str]) -> bool {
        self.decorators().any(|name| names.contains(&name))
    }

    pub fn decorators(&self) -> impl Iterator<Item = &'a str> {
        decorator_names(&self.node.decorator_list)
    }

    /// Whether only a derived class can say what it does.
    pub fn is_stub(&self) -> bool {
        let says_nothing = |stmt: &Stmt| match stmt {
            Stmt::Expr(node) => node.value.is_literal_expr(),
            Stmt::Pass(_) | Stmt::Raise(_) => true,
            _ => false,
        };
        self.is_decorated(&["abstractmethod"]) || self.node.body.iter().all(says_nothing)
    }

    pub fn is_property(&self) -> bool {
        self.is_decorated(&["property", "cached_property", "setter", "getter"])
    }

    /// The object keeps the value, so other code can set it.
    pub fn is_cached(&self) -> bool {
        self.is_decorated(&["cached_property"])
    }
}

pub struct Class<'a> {
    pub name: String,
    pub file: usize,
    pub methods: HashMap<&'a str, Vec<Id>>,
    /// Attributes with a value that the body always sets.
    pub own: HashSet<&'a str>,
    /// Attributes with only a type.
    pub declared: HashSet<&'a str>,
    /// Attributes with an annotation, also in methods.
    pub typed: HashSet<&'a str>,
    /// Attributes that `@dataclass` and the like let the constructor set, in their order.
    pub fields: Vec<&'a str>,
    /// Something around the class can make a constructor for the fields.
    pub is_decorated: bool,
}

impl<'a> Class<'a> {
    fn new(name: String, file: usize, node: &'a StmtClassDef) -> Self {
        // Decorators that leave the class as it is.
        const PLAIN: [&str; 4] = ["final", "runtime_checkable", "total_ordering", "unique"];
        let mut decorators = decorator_names(&node.decorator_list);
        let mut class = Self {
            name,
            file,
            methods: HashMap::new(),
            own: HashSet::new(),
            declared: HashSet::new(),
            typed: HashSet::new(),
            fields: Vec::new(),
            is_decorated: decorators.any(|name| !PLAIN.contains(&name)),
        };
        for stmt in &node.body {
            match stmt {
                Stmt::Assign(node) => {
                    for name in node.targets.iter().filter_map(Expr::as_name_expr) {
                        class.own.insert(&name.id);
                        // Without a type only `attr.ib()` makes a field.
                        if field(&node.value) == Some(true) {
                            class.fields.push(&name.id);
                        }
                    }
                }
                Stmt::AnnAssign(node) => {
                    let Some(name) = node.target.as_name_expr() else {
                        continue;
                    };
                    class.typed.insert(&name.id);
                    match &node.value {
                        Some(_) => class.own.insert(&name.id),
                        None => class.declared.insert(&name.id),
                    };
                    let annotation = match &*node.annotation {
                        Expr::Subscript(node) => &node.value,
                        other => other,
                    };
                    let is_field = node.value.as_ref().and_then(|value| field(value));
                    if last_name(annotation) != "ClassVar" && is_field != Some(false) {
                        class.fields.push(&name.id);
                    }
                }
                _ => {}
            }
        }
        let own = &class.own;
        class.declared.retain(|name| !own.contains(name));
        class
    }
}

/// Whether the constructor can set what a call such as `field()` describes.
fn field(value: &Expr) -> Option<bool> {
    let call = value.as_call_expr()?;
    if !["field", "Field", "ib", "attrib"].contains(&last_name(&call.func)) {
        return None;
    }
    let init = call.arguments.find_keyword("init");
    let init = init.and_then(|init| init.value.as_boolean_literal_expr());
    Some(init.is_none_or(|init| init.value))
}

fn last_name(expression: &Expr) -> &str {
    match expression {
        Expr::Name(name) => &name.id,
        Expr::Attribute(attribute) => &attribute.attr,
        _ => "",
    }
}

/// The last part of each name, for example `property` in `functools.cached_property`.
fn decorator_names(all: &[Decorator]) -> impl Iterator<Item = &str> {
    all.iter().map(|decorator| match &decorator.expression {
        Expr::Call(call) => last_name(&call.func),
        name => last_name(name),
    })
}

/// What the core gets to know about a function. Equal names in a file are one object.
pub struct Definition {
    pub kind: &'static str,
    pub name: String,
    pub line: u32,
    contents: Vec<String>,
}

impl Definition {
    pub fn content(&self) -> String {
        match self.contents.as_slice() {
            [one] => one.clone(),
            all => all
                .iter()
                .fold(Fingerprint::new("parts"), Fingerprint::with)
                .finish(),
        }
    }
}

#[derive(Default)]
pub struct Index<'a> {
    pub funcs: Vec<Func<'a>>,
    pub classes: Vec<Class<'a>>,
    /// By file and start.
    pub func_at: HashMap<(usize, TextSize), Id>,
    pub class_at: HashMap<(usize, TextSize), Id>,
    /// Of each file.
    pub definitions: Vec<Vec<Definition>>,
    /// Names that each file binds.
    pub names: Vec<HashSet<&'a str>>,
    /// Those with an annotation.
    pub typed: Vec<HashSet<&'a str>>,
    /// Names of all definitions, without what is in front of them.
    pub known: HashSet<&'a str>,
    /// Only those of methods.
    pub methods: HashSet<&'a str>,
}

impl<'a> Index<'a> {
    pub fn new(files: &'a [File]) -> Self {
        let mut index = Self::default();
        for (id, file) in files.iter().enumerate() {
            index.definitions.push(Vec::new());
            index.names.push(HashSet::new());
            index.typed.push(HashSet::new());
            let mut collector = Collector {
                index: &mut index,
                source: file,
                file: id,
                scopes: Vec::new(),
                by_name: HashMap::new(),
            };
            collector.visit_body(&file.body);
        }
        index
    }
}

#[derive(Clone, Copy)]
enum Scope {
    Class(Id),
    Func(Id),
}

struct Collector<'c, 'a> {
    index: &'c mut Index<'a>,
    source: &'c File<'a>,
    file: usize,
    scopes: Vec<Scope>,
    /// Definitions of this file.
    by_name: HashMap<String, usize>,
}

impl<'a> Collector<'_, 'a> {
    fn bind(&mut self, name: &'a str) {
        if self.scopes.is_empty() {
            self.index.names[self.file].insert(name);
        }
    }

    /// `name: Type` of a file, or `self.name: Type` in a method.
    fn annotated(&mut self, target: &'a Expr) {
        match target {
            Expr::Name(name) if self.scopes.is_empty() => {
                self.index.typed[self.file].insert(&name.id);
            }
            Expr::Attribute(node) if node.value.as_name_expr().is_some_and(|n| n.id == "self") => {
                let class = self.scopes.iter().rev().find_map(|scope| match scope {
                    Scope::Class(id) => Some(*id),
                    Scope::Func(_) => None,
                });
                if let Some(class) = class {
                    self.index.classes[class].typed.insert(&node.attr);
                }
            }
            _ => {}
        }
    }

    fn home(&self) -> Option<Id> {
        let funcs = self.scopes.iter().filter_map(|scope| match scope {
            Scope::Func(id) => Some(*id),
            Scope::Class(_) => None,
        });
        funcs.map(|id| self.index.funcs[id].home).next()
    }

    fn full_name(&self, name: &str) -> String {
        let outer = match self.scopes.last() {
            Some(Scope::Class(id)) => &self.index.classes[*id].name,
            Some(Scope::Func(id)) => {
                let func = &self.index.funcs[*id];
                &self.index.definitions[self.file][func.definition].name
            }
            None => &self.source.module,
        };
        format!("{outer}.{name}")
    }

    fn function(&mut self, node: &'a StmtFunctionDef) {
        let id = self.index.funcs.len();
        let class = match self.scopes.last() {
            Some(Scope::Class(id)) => Some(*id),
            _ => None,
        };
        let home = self.home();
        let definition = match home {
            Some(home) => self.index.funcs[home].definition,
            None => self.define(node, class.is_some()),
        };
        self.index.funcs.push(Func {
            node,
            file: self.file,
            class,
            home: home.unwrap_or(id),
            definition,
            is_generator: false,
            has_inner: false,
            shared: HashSet::new(),
        });
        self.index
            .func_at
            .insert((self.file, node.range.start()), id);
        if let Some(class) = class {
            let methods = &mut self.index.classes[class].methods;
            methods.entry(node.name.as_str()).or_default().push(id);
        }
        if let Some(home) = home {
            self.index.funcs[home].has_inner = true;
        }
        self.scopes.push(Scope::Func(id));
        self.visit_body(&node.body);
        self.scopes.pop();
    }

    fn define(&mut self, node: &'a StmtFunctionDef, is_method: bool) -> usize {
        let name = self.full_name(&node.name);
        self.index.known.insert(node.name.as_str());
        if is_method {
            self.index.methods.insert(node.name.as_str());
        }
        let content = self.source.contents.get(&node.range.start());
        let content = content.cloned().unwrap_or_default();
        let all = &mut self.index.definitions[self.file];
        let known = *self.by_name.entry(name.clone()).or_insert(all.len());
        if let Some(definition) = all.get_mut(known) {
            definition.contents.push(content);
            return known;
        }
        all.push(Definition {
            kind: if is_method { "method" } else { "function" },
            name,
            line: self.source.line(node.name.range().start()),
            contents: vec![content],
        });
        known
    }

    fn class(&mut self, node: &'a StmtClassDef) {
        let id = self.index.classes.len();
        let class = Class::new(self.full_name(&node.name), self.file, node);
        self.index.classes.push(class);
        self.index
            .class_at
            .insert((self.file, node.range.start()), id);
        self.scopes.push(Scope::Class(id));
        self.visit_body(&node.body);
        self.scopes.pop();
    }
}

impl<'a> Visitor<'a> for Collector<'_, 'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(node) => {
                self.bind(&node.name);
                self.function(node);
            }
            Stmt::ClassDef(node) => {
                self.bind(&node.name);
                self.class(node);
            }
            Stmt::Global(node) => {
                let names = node.names.iter().map(|name| name.as_str());
                self.index.names[self.file].extend(names);
            }
            Stmt::Nonlocal(node) => {
                if let Some(home) = self.home() {
                    let names = node.names.iter().map(|name| name.as_str());
                    self.index.funcs[home].shared.extend(names);
                }
            }
            Stmt::Import(node) => {
                for alias in &node.names {
                    let first = alias.name.split('.').next().unwrap_or_default();
                    self.bind(alias.asname.as_ref().map_or(first, |name| name.as_str()));
                }
            }
            Stmt::ImportFrom(node) => {
                for alias in &node.names {
                    self.bind(alias.asname.as_ref().unwrap_or(&alias.name));
                }
            }
            Stmt::AnnAssign(node) => {
                self.annotated(&node.target);
                visitor::walk_stmt(self, stmt);
            }
            _ => visitor::walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Name(name) if name.ctx.is_store() => self.bind(&name.id),
            Expr::Yield(_) | Expr::YieldFrom(_) => {
                if let Some(Scope::Func(id)) = self.scopes.last() {
                    self.index.funcs[*id].is_generator = true;
                }
            }
            _ => {}
        }
        visitor::walk_expr(self, expr);
    }

    fn visit_except_handler(&mut self, handler: &'a ExceptHandler) {
        let ExceptHandler::ExceptHandler(node) = handler;
        if let Some(name) = &node.name {
            self.bind(name);
        }
        visitor::walk_except_handler(self, handler);
    }

    fn visit_pattern(&mut self, pattern: &'a Pattern) {
        let name = match pattern {
            Pattern::MatchAs(p) => p.name.as_ref(),
            Pattern::MatchStar(p) => p.name.as_ref(),
            Pattern::MatchMapping(_) => None,
            _ => None,
        };
        if let Some(name) = name {
            self.bind(name);
        }
        visitor::walk_pattern(self, pattern);
    }
}
