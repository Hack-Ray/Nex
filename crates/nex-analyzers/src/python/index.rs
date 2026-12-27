//! All functions and classes of the project, before any of them is understood.

use super::source::File;
use super::value::Id;
use nex_core::fingerprint::Fingerprint;
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{ExceptHandler, Expr, Pattern, Stmt, StmtClassDef, StmtFunctionDef};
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
    /// By the last part of its name, for example `property` in `functools.cached_property`.
    pub fn is_decorated(&self, names: &[&str]) -> bool {
        self.decorators().any(|name| names.contains(&name))
    }

    pub fn decorators(&self) -> impl Iterator<Item = &'a str> {
        let name = |expression: &'a Expr| match expression {
            Expr::Name(name) => name.id.as_str(),
            Expr::Attribute(attribute) => attribute.attr.as_str(),
            _ => "",
        };
        let expressions = self.node.decorator_list.iter().map(|d| &d.expression);
        expressions.map(move |e| match e {
            Expr::Call(call) => name(&call.func),
            _ => name(e),
        })
    }

    pub fn is_property(&self) -> bool {
        self.is_decorated(&["property", "cached_property", "setter", "getter"])
    }
}

pub struct Class<'a> {
    pub name: String,
    pub methods: HashMap<&'a str, Vec<Id>>,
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
    /// Names of all definitions, without what is in front of them.
    pub known: HashSet<&'a str>,
}

impl<'a> Index<'a> {
    pub fn new(files: &'a [File]) -> Self {
        let mut index = Self::default();
        for (id, file) in files.iter().enumerate() {
            index.definitions.push(Vec::new());
            index.names.push(HashSet::new());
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
        self.index.classes.push(Class {
            name: self.full_name(&node.name),
            methods: HashMap::new(),
        });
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
