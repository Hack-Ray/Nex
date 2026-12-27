//! Finds the SQL in PL/pgSQL. Like PostgreSQL itself, it only looks at the words that start
//! and end a statement, and leaves queries and expressions to the SQL parser.

use super::lex::{decode, tokens, Kind, Token, Unterminated};
use super::script::{relative, Style};
use super::walk::Walker;
use pg_query::ParserOptions;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    Begin,
    /// `BEGIN` after its `EXCEPTION`, where WHEN names errors.
    Exception,
    If,
    Loop,
    Case,
}

struct Body<'b, 'w, 'a> {
    walker: &'b mut Walker<'a>,
    text: &'w str,
    tokens: Vec<Token>,
    at: usize,
    /// The walker has a branch for each.
    open: Vec<Block>,
    /// The innermost CASE or EXCEPTION comes to its first WHEN.
    first: bool,
    cursors: HashSet<String>,
    /// The text cannot be a body, which is said once.
    broken: bool,
}

pub fn run(walker: &mut Walker, text: &str) {
    let tokens = match tokens(text) {
        Ok(tokens) => tokens,
        Err(Unterminated(at)) => {
            let line = walker.line(at);
            let detail = "a string, name or comment does not end; the body is not analyzed";
            return walker.report("parse_error", detail, line);
        }
    };
    let mut body = Body {
        walker,
        text,
        tokens,
        at: 0,
        open: Vec::new(),
        first: false,
        cursors: HashSet::new(),
        broken: false,
    };
    // `RETURN` leads to its end.
    body.walker.flow.enter();
    body.options();
    let mut done = false;
    while body.at < body.tokens.len() {
        let before = body.at;
        body.step();
        // `END` of the outermost block.
        done |= body.open.is_empty() && body.word(before, "end");
        body.at = body.at.max(before + 1);
    }
    if !body.open.is_empty() || !done {
        body.wrong(body.tokens.len().saturating_sub(1));
    }
    while body.open.pop().is_some() {
        body.walker.flow.leave(true);
    }
    body.walker.flow.leave(true);
}

impl Body<'_, '_, '_> {
    fn word(&self, index: usize, word: &str) -> bool {
        let token = self.tokens.get(index);
        token.is_some_and(|t| t.is_word(self.text, word))
    }

    fn any(&self, index: usize, words: &[&str]) -> bool {
        words.iter().any(|word| self.word(index, word))
    }

    fn sign(&self, index: usize, sign: &str) -> bool {
        let token = self.tokens.get(index);
        token.is_some_and(|t| t.is(self.text, sign))
    }

    fn is_name(&self, index: usize) -> bool {
        let token = self.tokens.get(index);
        token.is_some_and(|t| matches!(t.kind, Kind::Word | Kind::Quoted | Kind::Param))
    }

    fn line(&self, index: usize) -> u32 {
        let token = self.tokens.get(index).or(self.tokens.last());
        self.walker.line(token.map_or(0, |t| t.start))
    }

    fn wrong(&mut self, index: usize) {
        if !std::mem::replace(&mut self.broken, true) {
            let line = self.line(index);
            let detail = "syntax error; what follows in this body may be missing";
            self.walker.report("parse_error", detail, line);
        }
    }

    /// `#variable_conflict use_column`
    fn options(&mut self) {
        while self.sign(self.at, "#") {
            self.at += 3;
        }
    }

    /// The first token outside of parentheses that is one of the words or signs, or a
    /// semicolon. PostgreSQL ends expressions in the same way.
    fn until(&self, from: usize, stops: &[&str]) -> usize {
        let mut depth = 0_usize;
        for index in from..self.tokens.len() {
            let token = &self.tokens[index];
            if token.kind == Kind::Symbol {
                match token.of(self.text) {
                    "(" | "[" => depth += 1,
                    ")" | "]" => depth = depth.saturating_sub(1),
                    // Nothing holds a semicolon, so a parenthesis is missing.
                    ";" => return index,
                    sign if depth == 0 && stops.contains(&sign) => return index,
                    _ => {}
                }
            } else if depth == 0 && self.any(index, stops) {
                return index;
            }
        }
        self.tokens.len()
    }

    fn sql(&self, from: usize, to: usize) -> Option<(usize, String, Vec<Token>)> {
        let all = self.tokens.get(from..to).filter(|all| !all.is_empty())?;
        let (start, end) = (all[0].start, all[all.len() - 1].end);
        let sql = self.text.get(start..end)?.to_owned();
        Some((start, sql, relative(all, start)))
    }

    fn piece(&mut self, from: usize, to: usize, mode: ParserOptions) {
        match self.sql(from, to) {
            Some((start, sql, tokens)) => {
                self.walker.piece(&sql, tokens, start, mode);
            }
            None => self.wrong(from),
        }
    }

    fn expression(&mut self, from: usize, to: usize) {
        self.piece(from, to, ParserOptions::PLPGSQL_EXPR);
    }

    /// Expressions with commas between them.
    fn list(&mut self, mut from: usize, to: usize) {
        while from < to {
            let end = self.until(from, &[","]).min(to);
            self.expression(from, end);
            from = end + 1;
        }
    }

    /// A query or another SQL statement. `INTO` names variables here, not a new table.
    fn query(&mut self, from: usize, to: usize) {
        let Some((start, mut sql, _)) = self.sql(from, to) else {
            return self.wrong(from);
        };
        let inserts = |index: usize| index > from && self.any(index - 1, &["insert", "merge"]);
        let mut at = from;
        loop {
            at = self.until(at, &["into"]);
            if at >= to {
                break;
            }
            if inserts(at) {
                at += 1;
                continue;
            }
            let mut end = at + 1 + usize::from(self.word(at + 1, "strict"));
            loop {
                end = self.variable(end).0;
                if !self.sign(end, ",") {
                    break;
                }
                end += 1;
            }
            let last = self.tokens[end.min(to) - 1].end - start;
            let blank = self.tokens[at].start - start..last;
            sql.replace_range(blank.clone(), &" ".repeat(blank.len()));
            break;
        }
        // `PERFORM f(x)` is a SELECT without a result.
        if self.word(from, "perform") {
            sql.replace_range(..7, " SELECT");
        }
        // It can define a table, which needs a hash of the text as it was.
        let all = &self.tokens[from..to];
        self.walker.statement(self.text, all, &sql);
    }

    /// The index after `name.field[1]`, and how many names it has.
    fn variable(&self, mut at: usize) -> (usize, usize) {
        if !self.is_name(at) {
            return (at, 0);
        }
        let mut names = 1;
        let mut plain = true;
        at += 1;
        loop {
            if self.sign(at, ".") && self.is_name(at + 1) {
                names += usize::from(plain);
                at += 2;
            } else if self.sign(at, "[") {
                plain = false;
                let mut depth = 0_usize;
                while let Some(token) = self.tokens.get(at) {
                    match token.of(self.text) {
                        "[" => depth += 1,
                        "]" => depth -= 1,
                        ";" => return (at, names),
                        _ => {}
                    }
                    at += 1;
                    if depth == 0 {
                        break;
                    }
                }
            } else {
                return (at, names);
            }
        }
    }

    fn step(&mut self) {
        let at = self.at;
        let (after, names) = self.variable(at);
        if names > 0 && (self.sign(after, ":=") || self.sign(after, "=")) {
            let end = self.until(after, &[]);
            let mode = match names {
                1 => ParserOptions::PLPGSQL_ASSIGN1,
                2 => ParserOptions::PLPGSQL_ASSIGN2,
                _ => ParserOptions::PLPGSQL_ASSIGN3,
            };
            self.piece(at, end, mode);
            self.at = end + 1;
            return;
        }
        if self.sign(at, ";") {
            self.at += 1;
            return;
        }
        if self.sign(at, "<<") {
            self.at = self.until(at, &[">>"]) + 1;
            return;
        }
        let token = self.tokens[at];
        if token.kind != Kind::Word {
            // `(SELECT ...)` is a statement too, though a useless one.
            let end = self.until(at, &[]);
            self.wrong(at);
            self.at = end + 1;
            return;
        }
        let word = token.of(self.text).to_ascii_lowercase();
        let outside = self.open.is_empty() && !matches!(word.as_str(), "declare" | "begin");
        if outside {
            self.wrong(at);
        }
        let next = at + 1;
        match word.as_str() {
            "declare" => {
                self.at = next;
                while self.at < self.tokens.len() && !self.word(self.at, "begin") {
                    self.declaration();
                }
            }
            "begin" => {
                self.enter(Block::Begin);
                self.at = next;
            }
            "exception" => {
                match self.open.last_mut() {
                    Some(block @ Block::Begin) => {
                        *block = Block::Exception;
                        self.walker.flow.failed();
                        self.first = true;
                    }
                    _ => self.wrong(at),
                }
                self.at = next;
            }
            "when" => {
                let end = self.until(next, &["then"]);
                let first = std::mem::take(&mut self.first);
                if !first && matches!(self.open.last(), Some(Block::Case | Block::Exception)) {
                    self.walker.flow.other(false);
                }
                match self.open.last() {
                    Some(Block::Case) => self.list(next, end),
                    Some(Block::Exception) => {}
                    _ => self.wrong(at),
                }
                self.expect(end, "then");
            }
            "if" => {
                self.condition(next, "then");
                self.enter(Block::If);
            }
            "elsif" | "elseif" => {
                self.other(false);
                self.condition(next, "then");
            }
            "else" => {
                self.other(true);
                self.at = next;
            }
            "case" => {
                let end = self.until(next, &["when"]);
                if end > next {
                    self.expression(next, end);
                }
                self.enter(Block::Case);
                self.first = true;
                self.at = end;
            }
            "while" => {
                let end = self.until(next, &["loop"]);
                self.expression(next, end);
                self.at = end;
                self.start_loop();
            }
            "loop" => self.start_loop(),
            "for" => self.for_loop(),
            "foreach" => {
                let array = self.until(next, &["array"]);
                let end = self.until(next, &["loop"]);
                if array < end {
                    self.expression(array + 1, end);
                }
                self.at = end;
                self.start_loop();
            }
            "end" => self.end(),
            "exit" | "continue" => {
                let end = self.until(next, &[]);
                let when = self.until(next, &["when"]);
                if when < end {
                    self.expression(when + 1, end);
                }
                self.jump(next < when.min(end), word == "continue");
                self.at = end + 1;
            }
            "return" => {
                let end = self.until(next, &[]);
                if self.word(next, "query") {
                    match self.word(next + 1, "execute") {
                        true => self.execute(next + 2, end),
                        false => self.query(next + 1, end),
                    }
                } else {
                    let goes_on = self.word(next, "next");
                    let value = next + usize::from(goes_on);
                    if value < end {
                        self.expression(value, end);
                    }
                    if !goes_on {
                        self.walker.flow.reaches_end(self.open.len());
                    }
                }
                self.at = end + 1;
            }
            "raise" => {
                let end = self.until(next, &[]);
                let options = self.until(next, &["using"]).min(end);
                let values = self.until(next, &[","]).min(options);
                self.list(values + 1, options);
                let mut option = options + 1;
                while option < end {
                    let stop = self.until(option, &[","]).min(end);
                    self.expression(option + 2, stop);
                    option = stop + 1;
                }
                self.at = end + 1;
            }
            "assert" => {
                let end = self.until(next, &[]);
                self.list(next, end);
                self.at = end + 1;
            }
            "execute" => {
                let end = self.until(next, &[]);
                self.execute(next, end);
                self.at = end + 1;
            }
            "open" => self.open_cursor(),
            "fetch" | "move" | "close" | "get" | "null" => {
                self.at = self.until(next, &[]) + 1;
            }
            _ => {
                let end = self.until(at, &[]);
                self.query(at, end);
                self.at = end + 1;
            }
        }
    }

    /// Go on after the word that must be here.
    fn expect(&mut self, index: usize, word: &str) {
        if !self.word(index, word) {
            self.wrong(index);
        }
        self.at = index + 1;
    }

    fn condition(&mut self, from: usize, word: &str) {
        let end = self.until(from, &[word]);
        self.expression(from, end);
        self.expect(end, word);
    }

    fn enter(&mut self, block: Block) {
        self.open.push(block);
        self.walker.flow.enter();
    }

    /// `ELSIF` or `ELSE`
    fn other(&mut self, last: bool) {
        if matches!(self.open.last(), Some(Block::If | Block::Case)) {
            self.walker.flow.other(last);
        }
    }

    /// `EXIT` or `CONTINUE`, out of the innermost loop or up to a label.
    fn jump(&mut self, has_label: bool, continues: bool) {
        let ends = |block: &Block| match has_label {
            true => !matches!(block, Block::If | Block::Case),
            false => *block == Block::Loop,
        };
        let all = self.open.iter().rev().enumerate();
        let levels = all.filter(|(_, b)| ends(b)).map(|(level, _)| level);
        let most = if has_label { usize::MAX } else { 1 };
        for level in levels.take(most) {
            match continues {
                true => self.walker.flow.continues(level),
                false => self.walker.flow.reaches_end(level),
            }
        }
    }

    fn start_loop(&mut self) {
        self.enter(Block::Loop);
        self.expect(self.at, "loop");
    }

    /// `END [IF | LOOP | CASE] [label];`
    fn end(&mut self) {
        let next = self.at + 1;
        let block = self.open.pop();
        if block == Some(Block::Loop) {
            self.walker.starts_again(self.line(self.at));
        }
        if let Some(block) = block {
            let always = !matches!(block, Block::If | Block::Loop);
            self.walker.flow.leave(always);
        }
        let expected = match block {
            Some(Block::If) => Some("if"),
            Some(Block::Loop) => Some("loop"),
            Some(Block::Case) => Some("case"),
            _ => None,
        };
        let found = self.any(next, &["if", "loop", "case"]);
        let fits = match expected {
            Some(word) => self.word(next, word),
            None => !found && block.is_some(),
        };
        if !fits {
            self.wrong(self.at);
        }
        self.at = self.until(next, &[]) + 1;
    }

    fn declaration(&mut self) {
        let from = self.at;
        if self.sign(from, "<<") {
            self.at = self.until(from, &[">>"]) + 1;
            return;
        }
        if self.word(from, "declare") {
            self.at += 1;
            return;
        }
        let end = self.until(from, &[]);
        let cursor = (from + 1..end.min(from + 4)).find(|&i| self.word(i, "cursor"));
        if let Some(cursor) = cursor {
            let query = self.until(cursor + 1, &["for", "is"]);
            if let Some(name) = self.name(from) {
                self.cursors.insert(name);
            }
            if query < end {
                self.query(query + 1, end);
            }
        } else {
            let value = self.until(from + 1, &[":=", "=", "default"]);
            if value < end {
                self.expression(value + 1, end);
            }
        }
        self.at = end + 1;
    }

    fn name(&self, index: usize) -> Option<String> {
        let token = self.tokens.get(index)?;
        let name = token.of(self.text);
        match token.kind {
            Kind::Word => Some(name.to_ascii_lowercase()),
            Kind::Quoted => Some(name.trim_matches('"').to_owned()),
            _ => None,
        }
    }

    fn for_loop(&mut self) {
        let start = self.until(self.at + 1, &["in"]);
        let end = self.until(self.at + 1, &["loop"]);
        if start >= end {
            self.wrong(self.at);
            self.at = end;
            return self.start_loop();
        }
        let from = start + 1;
        let is_cursor = self
            .name(from)
            .is_some_and(|name| self.cursors.contains(&name));
        let range = from + usize::from(self.word(from, "reverse"));
        let dots = self.until(range, &[".."]);
        if self.word(from, "execute") {
            self.execute(from + 1, end);
        } else if is_cursor && (from + 1 == end || self.sign(from + 1, "(")) {
            self.arguments(from + 1);
        } else if dots < end {
            let by = self.until(dots + 1, &["by"]).min(end);
            self.expression(range, dots);
            self.expression(dots + 1, by);
            if by < end {
                self.expression(by + 1, end);
            }
        } else {
            self.query(from, end);
        }
        self.at = end;
        self.start_loop();
    }

    /// Those of a cursor, `(1, last := f(x))`.
    fn arguments(&mut self, from: usize) {
        if !self.sign(from, "(") {
            return;
        }
        let mut depth = 0_usize;
        let mut start = from + 1;
        for index in from..self.tokens.len() {
            let token = self.tokens[index].of(self.text);
            let ends = depth == 1 && matches!(token, "," | ")");
            match token {
                "(" | "[" => depth += 1,
                ")" | "]" => depth -= 1,
                _ => {}
            }
            if ends {
                let named = self.sign(start + 1, ":=") || self.sign(start + 1, "=>");
                let value = start + if named { 2 } else { 0 };
                if value < index {
                    self.expression(value, index);
                }
                start = index + 1;
            }
            if depth == 0 {
                return;
            }
        }
    }

    fn open_cursor(&mut self) {
        let next = self.at + 1;
        let end = self.until(next, &[]);
        let query = self.until(next, &["for"]);
        if query < end {
            match self.word(query + 1, "execute") {
                true => self.execute(query + 2, end),
                false => self.query(query + 1, end),
            }
        } else {
            self.arguments(next + 1);
        }
        self.at = end + 1;
    }

    /// `EXECUTE text [INTO ...] [USING ...]`. Only a text that is constant can be analyzed.
    fn execute(&mut self, from: usize, end: usize) {
        let to = self.until(from, &["into", "using"]).min(end);
        match self.constant(from, to) {
            Some((sql, points)) => {
                self.walker.nested(points, |w| w.run(&sql, Style::Plain));
            }
            None => {
                let line = self.line(from);
                let detail = "EXECUTE of a text that is put together at run time";
                self.walker.report("dynamic_sql", detail, line);
                self.expression(from, to);
            }
        }
        let using = self.until(from, &["using"]);
        if using < end {
            let into = self.until(using, &["into"]).min(end);
            self.list(using + 1, into);
        }
    }

    /// String constants, also with `||` between them.
    fn constant(&self, from: usize, to: usize) -> Option<(String, Vec<(usize, usize)>)> {
        let all = self.tokens.get(from..to)?;
        let mut sql = String::new();
        let mut points = Vec::new();
        for (index, token) in all.iter().enumerate() {
            if index % 2 == 1 {
                token.is(self.text, "||").then_some(())?;
                continue;
            }
            let is_text = matches!(token.kind, Kind::Text | Kind::Dollar);
            let (value, inner) = is_text.then(|| decode(token.of(self.text)))??;
            let place = |(at, outer)| (at + sql.len(), outer + token.start);
            points.extend(inner.into_iter().map(place));
            sql.push_str(&value);
        }
        (all.len() % 2 == 1).then_some((sql, points))
    }
}
