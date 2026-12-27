//! Splits scripts into statements, like psql does.

use super::lex::{starts_name, tokens, Kind, Lexer, Place, Token, Unterminated};
use super::session::Session;
use super::walk::Walker;
use std::ops::Range;

/// Stands in a name for a variable. It is as long as the shortest `:x` and no letter.
pub const VARIABLE: char = '\u{7ff}';

/// Statements with more tokens lose rows of constants before they are parsed. The syntax
/// tree of a large INSERT would take a hundred times its size.
const LARGE: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// A file, which can have commands and variables of psql.
    Script,
    /// SQL in a program with parameters like `:name`, by their first character.
    Parameters(u8),
    /// Only SQL.
    Plain,
}

#[derive(Default)]
struct Statement {
    tokens: Vec<Token>,
    edits: Vec<(Range<usize>, Edit)>,
    /// Open parentheses and brackets.
    depth: usize,
    brackets: usize,
    /// Open blocks inside of BEGIN ATOMIC, whose statements belong to the function.
    atomic: usize,
}

/// What stands in the parsed text instead. The length stays, and so do all places.
#[derive(Clone, Copy)]
enum Edit {
    Blank,
    Name,
    Text,
}

impl Statement {
    fn word(&self, text: &str, index: usize, word: &str) -> bool {
        self.tokens
            .get(index)
            .is_some_and(|t| t.is_word(text, word))
    }

    /// `CREATE [OR REPLACE] <what>`
    fn creates(&self, text: &str, what: &str) -> bool {
        let at = if self.word(text, 1, "or") { 3 } else { 1 };
        self.word(text, 0, "create") && self.word(text, at, what)
    }

    fn push(&mut self, text: &str, token: Token) {
        match token.of(text) {
            "(" => self.depth += 1,
            "[" => (self.depth, self.brackets) = (self.depth + 1, self.brackets + 1),
            ")" => self.depth = self.depth.saturating_sub(1),
            "]" => {
                self.depth = self.depth.saturating_sub(1);
                self.brackets = self.brackets.saturating_sub(1);
            }
            _ if token.kind != Kind::Word => {}
            word if self.atomic > 0 => {
                if word.eq_ignore_ascii_case("case") {
                    self.atomic += 1;
                } else if word.eq_ignore_ascii_case("end") {
                    self.atomic -= 1;
                }
            }
            word if word.eq_ignore_ascii_case("atomic") => {
                let begins = |t: &Token| t.is_word(text, "begin");
                let routine = self.creates(text, "function") || self.creates(text, "procedure");
                self.atomic = usize::from(routine && self.tokens.last().is_some_and(begins));
            }
            _ => {}
        }
        self.tokens.push(token);
    }

    /// A semicolon does not end it here.
    fn goes_on(&self, text: &str) -> bool {
        self.atomic > 0 || (self.depth > 0 && self.creates(text, "rule"))
    }

    fn reads_stdin(&self, text: &str) -> bool {
        let words = self.tokens.windows(2);
        self.word(text, 0, "copy")
            && words.into_iter().any(|w| {
                w[0].is_word(text, "from")
                    && (w[1].is_word(text, "stdin") || w[1].is_word(text, "pstdin"))
            })
    }
}

/// The text with the edits, of the same length.
fn edited(text: &str, range: Range<usize>, edits: &mut [(Range<usize>, Edit)]) -> String {
    edits.sort_by_key(|(place, _)| (place.start, std::cmp::Reverse(place.end)));
    let mut sql = String::with_capacity(range.len());
    let mut at = range.start;
    for (place, edit) in edits.iter().filter(|(place, _)| place.end <= range.end) {
        if place.start < at {
            continue;
        }
        sql.push_str(text.get(at..place.start).unwrap_or_default());
        let fill = |sql: &mut String, length: usize, with: &str| {
            sql.extend(std::iter::repeat_n(with, length));
        };
        match edit {
            Edit::Blank => fill(&mut sql, place.len(), " "),
            Edit::Name => {
                sql.push(VARIABLE);
                fill(&mut sql, place.len() - 2, "_");
            }
            Edit::Text => {
                sql.push('\'');
                sql.push(VARIABLE);
                fill(&mut sql, place.len().saturating_sub(4), "_");
                sql.push('\'');
            }
        }
        at = place.end;
    }
    sql.push_str(text.get(at..range.end).unwrap_or_default());
    sql
}

/// Rows of VALUES after the first one that have only constants.
fn constant_rows(text: &str, tokens: &[Token], edits: &mut Vec<(Range<usize>, Edit)>) {
    let constant = |t: &Token| match t.kind {
        Kind::Text | Kind::Number => true,
        Kind::Symbol => matches!(t.of(text), "," | "-" | "+"),
        Kind::Word => ["null", "true", "false", "default"]
            .iter()
            .any(|word| t.is_word(text, word)),
        _ => false,
    };
    // The index after a row that starts here.
    let row = |at: usize| {
        let inner = tokens.get(at).filter(|t| t.is(text, "("))?;
        let length = tokens[at + 1..].iter().take_while(|t| constant(t)).count();
        let end = at + 1 + length;
        let closes = tokens.get(end).is_some_and(|t| t.is(text, ")"));
        (closes && inner.start < tokens[end].end).then_some(end + 1)
    };
    let mut at = 0;
    while at < tokens.len() {
        at += 1;
        if !tokens[at - 1].is_word(text, "values") {
            continue;
        }
        while let Some(end) = row(at) {
            let more = |at: usize| tokens.get(at).is_some_and(|t| t.is(text, ","));
            let mut last = end;
            while let Some(end) = more(last).then(|| row(last + 1)).flatten() {
                last = end;
            }
            if last > end {
                edits.push((tokens[end].start..tokens[last - 1].end, Edit::Blank));
            }
            at = last + usize::from(more(last));
            // The row after it is not constant.
            if row(at).is_none() {
                break;
            }
        }
    }
}

impl Walker<'_> {
    /// Analyze every statement. [`Walker::place`] tells where the text is.
    pub fn run(&mut self, text: &str, style: Style) {
        let mut lexer = Lexer::new(text);
        let mut statement = Statement::default();
        loop {
            let mut token = match lexer.next() {
                Ok(Some(token)) => token,
                Ok(None) => break,
                Err(Unterminated(at)) => {
                    let line = self.line(at);
                    let detail =
                        "a string, name or comment does not end; from here on nothing is analyzed";
                    self.report("parse_error", detail, line);
                    let from = statement.tokens.first().map_or(at, |t| t.start);
                    self.outside_raw(text.get(from..).unwrap_or_default());
                    return;
                }
            };
            if style == Style::Script && token.is(text, "\\") {
                self.command(text, &mut lexer, &mut statement);
                continue;
            }
            let sign = match style {
                Style::Plain => None,
                Style::Script => Some(":"),
                Style::Parameters(b'@') => Some("@"),
                Style::Parameters(_) => Some(":"),
            };
            // `JSON_OBJECT('a':b)` has no variable.
            let after_text = matches!(statement.tokens.last(), Some(t) if t.kind == Kind::Text);
            let can_be = statement.brackets == 0 && !after_text;
            if sign.is_some_and(|s| token.is(text, s)) && can_be {
                if let Some((end, edit)) = variable(text, token.end) {
                    token.end = end;
                    token.kind = match edit {
                        Edit::Text => Kind::Text,
                        _ => Kind::Word,
                    };
                    statement.edits.push((token.start..end, edit));
                    lexer.at = end;
                }
            }
            if token.is(text, ";") && !statement.goes_on(text) {
                self.finish_statement(text, &mut lexer, &mut statement, style);
            } else {
                statement.push(text, token);
            }
        }
        self.finish_statement(text, &mut lexer, &mut statement, Style::Plain);
    }

    fn finish_statement(
        &mut self,
        text: &str,
        lexer: &mut Lexer,
        statement: &mut Statement,
        style: Style,
    ) {
        let mut done = std::mem::take(statement);
        let data = style == Style::Script && done.reads_stdin(text);
        self.parse_statement(text, &mut done);
        if data {
            self.skip_data(text, lexer);
        }
    }

    fn parse_statement(&mut self, text: &str, statement: &mut Statement) {
        let tokens = &statement.tokens;
        let (Some(first), Some(last)) = (tokens.first(), tokens.last()) else {
            return;
        };
        let range = first.start..last.end;
        if tokens.len() > LARGE {
            constant_rows(text, tokens, &mut statement.edits);
        }
        let sql = edited(text, range, &mut statement.edits);
        self.statement(text, tokens, &sql);
    }

    /// The rows after `COPY ... FROM stdin;`, up to a line with `\.`
    fn skip_data(&mut self, text: &str, lexer: &mut Lexer) {
        let next_line = |at: usize| {
            let end = lexer.line_end(at);
            let crlf = text.get(end..).is_some_and(|rest| rest.starts_with("\r\n"));
            (end, (end + 1 + usize::from(crlf)).min(text.len()))
        };
        let start = next_line(lexer.at).1;
        let mut at = start;
        while at < text.len() {
            let (end, next) = next_line(at);
            if text.get(at..end) == Some("\\.") {
                self.outside_raw(text.get(start..at).unwrap_or_default());
                lexer.at = end;
                return;
            }
            at = next;
        }
    }

    /// A command of psql, up to the end of its line.
    fn command(&mut self, text: &str, lexer: &mut Lexer, statement: &mut Statement) {
        let start = lexer.at - 1;
        let mut end = lexer.line_end(lexer.at);
        let rest = text.get(lexer.at..end).unwrap_or_default();
        if rest.starts_with(';') {
            lexer.at += 1;
            return self.finish_statement(text, lexer, statement, Style::Plain);
        }
        let length = rest.find([' ', '\t', '\\']).unwrap_or(rest.len());
        let (name, arguments) = rest.split_at(length);
        let line = self.line(start);
        match name {
            "g" | "gx" | "gset" | "gexec" | "gdesc" | "crosstabview" | "watch" | "parse"
            | "sendpipeline" => {
                self.finish_statement(text, lexer, statement, Style::Plain);
                if name == "gexec" {
                    self.report("dynamic_sql", "\\gexec runs the rows of its query", line);
                }
            }
            "i" | "ir" | "include" | "include_relative" => {
                let detail = format!("\\{name} runs another file, which can change what follows");
                self.report("included_file", detail, line);
            }
            "c" | "connect" => {
                let mut words = arguments.split_whitespace();
                let target = words.find(|word| !word.starts_with("-reuse-previous"));
                match target {
                    None | Some("-") => {}
                    Some(target) => {
                        let plain = target.trim_matches('"');
                        let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '$');
                        if !plain.is_empty() && plain.chars().all(is_name) {
                            self.connect(Some(plain.to_owned()));
                        } else {
                            self.connect(None);
                            let detail = "\\connect does not name its database";
                            self.report("unknown_database", detail, line);
                        }
                    }
                }
                self.flow.session = Session::default();
            }
            "copy" => {
                // The statement can hold parentheses with line ends in newer versions of psql.
                let mut copy = Statement::default();
                let line = text.get(lexer.at..end).unwrap_or_default();
                match tokens(line) {
                    Ok(all) => {
                        for t in all {
                            let (start, end) = (t.start + lexer.at, t.end + lexer.at);
                            copy.push(text, Token { start, end, ..t });
                        }
                        file_name(text, end, &mut copy);
                        let data = copy.reads_stdin(text);
                        self.parse_statement(text, &mut copy);
                        lexer.at = end;
                        if data {
                            self.skip_data(text, lexer);
                            end = lexer.at;
                        }
                    }
                    Err(_) => {
                        let detail = "\\copy cannot be understood; it is not analyzed";
                        let line = self.line(start);
                        self.report("parse_error", detail, line);
                    }
                }
                lexer.at = end;
                return;
            }
            // `\bind 1 \g` has another command after its parameters.
            "bind" | "bind_named" => {
                if let Some(at) = arguments.rfind('\\') {
                    end = lexer.at + length + at;
                }
            }
            "if" => self.flow.enter(),
            "elif" | "else" => self.flow.other(name == "else"),
            "endif" => self.flow.leave(false),
            _ => {}
        }
        if !matches!(name, "restrict" | "unrestrict") {
            self.outside_raw(text.get(start..end).unwrap_or_default());
        }
        lexer.at = end;
    }
}

/// `\copy` takes file names without quotes, and `pstdin`.
fn file_name(text: &str, line_end: usize, copy: &mut Statement) {
    let mut depth = 0;
    for index in 0..copy.tokens.len() {
        let token = copy.tokens[index];
        match token.of(text) {
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        if depth != 0 || !["from", "to"].iter().any(|w| token.is_word(text, w)) {
            continue;
        }
        let Some(next) = copy.tokens.get(index + 1).copied() else {
            return;
        };
        let known = ["stdin", "stdout", "program"];
        if next.kind == Kind::Text || known.iter().any(|w| next.is_word(text, w)) {
            return;
        }
        if ["pstdin", "pstdout"].iter().any(|w| next.is_word(text, w)) {
            copy.edits.push((next.start..next.start + 1, Edit::Blank));
            return;
        }
        let rest = text.get(next.start..line_end).unwrap_or_default();
        let end = next.start + rest.find(char::is_whitespace).unwrap_or(rest.len());
        if end - next.start >= 4 {
            copy.edits.push((next.start..end, Edit::Text));
        }
        return;
    }
}

/// The end of a variable whose name starts here, and what stands for it.
fn variable(text: &str, at: usize) -> Option<(usize, Edit)> {
    let rest = text.get(at..)?;
    let first = *rest.as_bytes().first()?;
    let in_name = |c: char| c.is_alphanumeric() || c == '_';
    if starts_name(first) {
        let length = rest.find(|c| !in_name(c)).unwrap_or(rest.len());
        return (length > 0).then_some((at + length, Edit::Name));
    }
    let edit = match first {
        b'\'' => Edit::Text,
        b'"' => Edit::Name,
        _ => return None,
    };
    let length = rest[1..].find(first as char)?;
    let valid = length > 0 && rest[1..=length].chars().all(in_name);
    valid.then_some((at + length + 2, edit))
}

/// Add the code of the tokens to what is hashed. `body` is the string at this offset, which
/// is code itself.
pub fn feed(out: &mut Vec<u8>, text: &str, all: &[Token], body: Option<usize>) {
    for token in all {
        let part = token.of(text);
        if body == Some(token.start) {
            let value = super::lex::decode(part).map(|(value, _)| value);
            if let Some((value, inner)) = value.and_then(|v| tokens(&v).ok().map(|t| (v, t))) {
                feed(out, &value, &inner, None);
                continue;
            }
        }
        if !token.is(text, ";") {
            feed_raw(out, part);
        }
    }
}

pub fn feed_raw(out: &mut Vec<u8>, part: &str) {
    let part = part.replace("\r\n", "\n");
    out.extend((part.len() as u64).to_le_bytes());
    out.extend(part.as_bytes());
}

/// Tokens of a part of the text, with places in that part.
pub fn relative(all: &[Token], start: usize) -> Vec<Token> {
    let relative = |t: &Token| Token {
        start: t.start - start,
        end: t.end - start,
        ..*t
    };
    all.iter().map(relative).collect()
}

pub type Points = Vec<(usize, usize)>;

/// Offsets of the value of the string at `start`, in the text around it.
pub fn shifted(points: Points, start: usize) -> Points {
    let shift = |(inner, outer): (usize, usize)| (inner, outer + start);
    points.into_iter().map(shift).collect()
}

/// The place of a part of the text.
pub fn part(place: &std::rc::Rc<Place>, start: usize) -> std::rc::Rc<Place> {
    Place::inside(place, vec![(0, start)])
}
