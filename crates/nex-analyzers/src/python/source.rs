//! One file: its syntax tree, and hashes of its code.

use crate::postgres::lex::Lines;
use nex_core::fingerprint::Fingerprint;
use ruff_python_ast::token::{Token, TokenKind};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, PySourceType, Stmt, Suite};
use ruff_python_parser::{lexer, parse_expression, parse_unchecked_source, Mode};
use ruff_text_size::{Ranged, TextRange, TextSize};
use std::collections::HashMap;

/// Parser and walk are recursive. CPython stops at 200 parentheses and 100 indentations, and
/// its compiler at some thousand operators in a row.
const MAX_NESTING: usize = 20_000;
const MAX_INDENTATION: usize = 200;
/// Longer ones are no names of types.
const MAX_ANNOTATION: usize = 1000;

pub struct File<'u> {
    /// Index of the source.
    pub source: usize,
    pub path: &'u str,
    /// Its classes stand for others only in tests.
    pub is_test: bool,
    /// With dots, from the folder of the source on.
    pub module: String,
    pub text: &'u str,
    pub lines: Lines,
    /// Empty when the file cannot be analyzed.
    pub body: Suite,
    /// Code and explanation of a finding, and its line.
    pub problem: Option<(&'static str, &'static str, u32)>,
    /// Hashes of functions by where they start.
    pub contents: HashMap<TextSize, String>,
    pub surroundings: Option<String>,
    /// Annotations that are written as a string, by where that starts.
    pub quoted: HashMap<TextSize, Expr>,
}

impl<'u> File<'u> {
    /// A mistake of the parser concerns only its file.
    pub fn new(source: usize, path: &'u str, module: String, text: &'u str) -> Self {
        let parse = || Self::parse(source, path, module.clone(), text);
        std::panic::catch_unwind(parse).unwrap_or_else(|_| Self {
            problem: Some(("analysis_failed", "the parser failed on this file", 1)),
            ..Self::empty(source, path, module, text)
        })
    }

    fn empty(source: usize, path: &'u str, module: String, text: &'u str) -> Self {
        Self {
            source,
            path,
            is_test: is_test(path),
            module,
            text,
            lines: Lines::new(text),
            body: Suite::new(),
            problem: None,
            contents: HashMap::new(),
            surroundings: None,
            quoted: HashMap::new(),
        }
    }

    fn parse(source: usize, path: &'u str, module: String, text: &'u str) -> Self {
        let mut file = Self::empty(source, path, module, text);
        if is_too_deep(text) {
            let detail = "a statement is nested too deeply or too long; the file is not analyzed";
            file.problem = Some(("analysis_failed", detail, 1));
            return file;
        }
        let parsed = parse_unchecked_source(text, PySourceType::Python);
        if let Some(error) = parsed.errors().first() {
            // The message of the parser can quote the text.
            let detail = "this is not valid in Python 3; the file is not analyzed";
            let line = file.line(error.location.start());
            file.problem = Some(("parse_error", detail, line));
            return file;
        }
        let mut functions = Vec::new();
        find_functions(parsed.suite(), &mut functions);
        file.hash(parsed.tokens(), &functions);
        file.body = parsed.into_suite();
        let mut quoted = Quoted::default();
        quoted.visit_body(&file.body);
        file.quoted = quoted.found;
        file
    }

    pub fn line(&self, at: TextSize) -> u32 {
        // An error at the end of the text is after its last line end.
        self.lines.of(at.to_usize().min(self.text.len()))
    }

    pub fn slice(&self, range: TextRange) -> &'u str {
        self.text
            .get(range.start().to_usize()..range.end().to_usize())
            .unwrap_or_default()
    }

    /// `functions` are in order and not inside of each other.
    fn hash(&mut self, tokens: &[Token], functions: &[TextRange]) {
        let mut around = Hasher::default();
        let mut functions = functions.iter().peekable();
        let mut inner: Option<(TextRange, Hasher)> = None;
        // Blocks that are open at the end of a function end after it.
        let mut open = 0;
        for token in tokens {
            if let Some((range, _)) = &inner {
                if token.range().start() >= range.end() {
                    let (range, hasher) = inner.take().expect("it was just there");
                    open += hasher.depth;
                    self.contents.insert(range.start(), hasher.finish());
                }
            }
            // Blocks before it can end at the same place.
            let is_layout = matches!(token.kind(), TokenKind::Indent | TokenKind::Dedent);
            let starts = |r: &&TextRange| !is_layout && token.range().start() >= r.start();
            if let Some(range) = functions.next_if(starts) {
                inner = Some((*range, Hasher::default()));
            }
            let text = self.slice(token.range());
            match &mut inner {
                Some((_, hasher)) => hasher.add(token.kind(), text),
                None if token.kind() == TokenKind::Dedent && open > 0 => open -= 1,
                None => around.add(token.kind(), text),
            }
        }
        if let Some((range, hasher)) = inner {
            self.contents.insert(range.start(), hasher.finish());
        }
        self.surroundings = Some(around.finish());
    }
}

fn is_test(path: &str) -> bool {
    let (folders, file) = path.rsplit_once('/').unwrap_or(("", path));
    let name = file.split('.').next().unwrap_or_default();
    folders.split('/').any(|f| matches!(f, "test" | "tests"))
        || name.starts_with("test_")
        || name.ends_with("_test")
        || matches!(name, "conftest" | "tests")
}

/// Of code without comments and layout, but with its blocks.
#[derive(Default)]
struct Hasher {
    bytes: Vec<u8>,
    /// Blocks that are open.
    depth: usize,
    /// The line has a token.
    is_open: bool,
}

impl Hasher {
    fn add(&mut self, kind: TokenKind, text: &str) {
        let mut put = |part: &str| {
            self.bytes.extend((part.len() as u64).to_le_bytes());
            self.bytes.extend(part.as_bytes());
        };
        match kind {
            TokenKind::Comment | TokenKind::NonLogicalNewline | TokenKind::EndOfFile => return,
            TokenKind::Newline if !self.is_open => return,
            TokenKind::Newline => put("\n"),
            TokenKind::Indent => {
                self.depth += 1;
                put("{");
            }
            TokenKind::Dedent => {
                self.depth = self.depth.saturating_sub(1);
                put("}");
            }
            _ if text.contains('\r') => put(&text.replace("\r\n", "\n")),
            _ => put(text),
        }
        let layout = [TokenKind::Newline, TokenKind::Indent, TokenKind::Dedent];
        self.is_open = !layout.contains(&kind);
    }

    fn finish(self) -> String {
        match self.bytes.is_empty() {
            true => nex_core::fingerprint::of_bytes(b""),
            false => Fingerprint::new("python").with(self.bytes).finish(),
        }
    }
}

/// Finds the strings in annotations and in the first argument of `cast`.
#[derive(Default)]
struct Quoted {
    found: HashMap<TextSize, Expr>,
    is_annotation: bool,
}

impl<'a> Visitor<'a> for Quoted {
    fn visit_annotation(&mut self, expr: &'a Expr) {
        let outer = std::mem::replace(&mut self.is_annotation, true);
        self.visit_expr(expr);
        self.is_annotation = outer;
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::StringLiteral(text) if self.is_annotation => {
                let value = text.value.to_str().trim();
                if value.len() < MAX_ANNOTATION {
                    if let Ok(parsed) = parse_expression(value) {
                        self.found.insert(text.range.start(), parsed.into_expr());
                    }
                }
            }
            Expr::Call(call) => {
                let is_cast = match &*call.func {
                    Expr::Name(name) => name.id == "cast",
                    Expr::Attribute(attribute) => &attribute.attr == "cast",
                    _ => false,
                };
                if let Some(first) = call.arguments.args.first().filter(|_| is_cast) {
                    self.visit_annotation(first);
                }
                visitor::walk_expr(self, expr);
            }
            _ => visitor::walk_expr(self, expr),
        }
    }
}

/// The parts of a statement that have statements themselves, but not those of functions and
/// classes.
pub fn blocks(stmt: &Stmt) -> Vec<&Suite> {
    match stmt {
        Stmt::If(s) => {
            let clauses = s.elif_else_clauses.iter().map(|c| &c.body);
            std::iter::once(&s.body).chain(clauses).collect()
        }
        Stmt::For(s) => vec![&s.body, &s.orelse],
        Stmt::While(s) => vec![&s.body, &s.orelse],
        Stmt::With(s) => vec![&s.body],
        Stmt::Try(s) => {
            let handlers = s.handlers.iter().filter_map(|h| h.as_except_handler());
            let handlers = handlers.map(|h| &h.body);
            let first = std::iter::once(&s.body).chain(handlers);
            first.chain([&s.orelse, &s.finalbody]).collect()
        }
        Stmt::Match(s) => s.cases.iter().map(|c| &c.body).collect(),
        _ => Vec::new(),
    }
}

/// Functions and methods, but not those inside of others.
fn find_functions(body: &Suite, found: &mut Vec<TextRange>) {
    for stmt in body {
        match stmt {
            Stmt::FunctionDef(function) => found.push(function.range),
            Stmt::ClassDef(class) => find_functions(&class.body, found),
            _ => blocks(stmt)
                .into_iter()
                .for_each(|b| find_functions(b, found)),
        }
    }
}

/// A bound for the depth of the syntax tree: of each open bracket and the statement, all that
/// is no string and comes after the last comma can be nested.
fn is_too_deep(text: &str) -> bool {
    let mut lexer = lexer::lex(text, Mode::Module);
    let mut open = vec![0];
    let (mut sum, mut indentation) = (0, 0);
    loop {
        let kind = lexer.next_token();
        let depth = open.len();
        let last = open.last_mut().expect("the statement is always there");
        match kind {
            TokenKind::EndOfFile => return false,
            TokenKind::Indent => indentation += 1,
            TokenKind::Dedent => indentation = usize::saturating_sub(indentation, 1),
            TokenKind::Newline | TokenKind::Semi => {
                open = vec![0];
                sum = 0;
            }
            TokenKind::Comma => sum -= std::mem::take(last),
            TokenKind::Comment | TokenKind::NonLogicalNewline | TokenKind::String => {}
            TokenKind::Lpar | TokenKind::Lsqb | TokenKind::Lbrace => {
                open.push(1);
                sum += 1;
            }
            TokenKind::Rpar | TokenKind::Rsqb | TokenKind::Rbrace if depth > 1 => {
                sum -= open.pop().unwrap_or(0);
                // `a(1)(2)(3)` is nested, although all brackets are closed.
                *open.last_mut().expect("the statement is always there") += 1;
                sum += 1;
            }
            _ => {
                *last += 1;
                sum += 1;
            }
        }
        if sum > MAX_NESTING || indentation > MAX_INDENTATION {
            return true;
        }
    }
}
