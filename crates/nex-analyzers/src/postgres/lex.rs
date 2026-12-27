//! Tokens of PostgreSQL with their places. The parser of PostgreSQL keeps neither comments
//! nor places of most words, and it refuses a whole script for one mistake.
//!
//! Follows `scan.l` of PostgreSQL 18 with `standard_conforming_strings = on`.

use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A keyword or a name without quotes.
    Word,
    /// A name in quotes.
    Quoted,
    /// `'...'` with any prefix.
    Text,
    /// `$tag$...$tag$`
    Dollar,
    /// `$1`
    Param,
    Number,
    Symbol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

impl Token {
    pub fn of<'t>(&self, text: &'t str) -> &'t str {
        text.get(self.start..self.end).unwrap_or_default()
    }

    /// In lower case for a word, otherwise nothing.
    pub fn is_word(&self, text: &str, word: &str) -> bool {
        self.kind == Kind::Word && self.of(text).eq_ignore_ascii_case(word)
    }

    pub fn is(&self, text: &str, symbol: &str) -> bool {
        self.kind == Kind::Symbol && self.of(text) == symbol
    }
}

/// The text ends inside of the comment, string or name that starts here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unterminated(pub usize);

pub struct Lexer<'t> {
    text: &'t str,
    pub at: usize,
    /// The end of the last `E'...'`. It goes on after a line end.
    escaped: Option<usize>,
}

const SYMBOLS: [&str; 11] = [
    "::", ":=", "..", "=>", "<<", ">>", "<=", ">=", "<>", "!=", "||",
];

pub fn starts_name(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn in_name(byte: u8) -> bool {
    starts_name(byte) || byte.is_ascii_digit() || byte == b'$'
}

impl<'t> Lexer<'t> {
    pub fn new(text: &'t str) -> Self {
        Self {
            text,
            at: 0,
            escaped: None,
        }
    }

    fn byte(&self, at: usize) -> u8 {
        self.text.as_bytes().get(at).copied().unwrap_or(0)
    }

    fn skip_while(&self, mut at: usize, test: impl Fn(u8) -> bool) -> usize {
        while at < self.text.len() && test(self.byte(at)) {
            at += 1;
        }
        at
    }

    /// The end of the line, before its line end.
    pub fn line_end(&self, at: usize) -> usize {
        self.skip_while(at, |b| b != b'\n' && b != b'\r')
    }

    fn skip_blank(&mut self) -> Result<(), Unterminated> {
        loop {
            self.at = self.skip_while(self.at, |b| b.is_ascii_whitespace() || b == 0x0b);
            let rest = &self.text.as_bytes()[self.at..];
            if rest.starts_with(b"--") {
                self.at = self.line_end(self.at);
            } else if rest.starts_with(b"/*") {
                let start = self.at;
                let mut depth = 0;
                loop {
                    match (self.byte(self.at), self.byte(self.at + 1)) {
                        (b'/', b'*') => (depth, self.at) = (depth + 1, self.at + 2),
                        (b'*', b'/') => (depth, self.at) = (depth - 1, self.at + 2),
                        _ => self.at += 1,
                    }
                    if depth == 0 {
                        break;
                    }
                    if self.at >= self.text.len() {
                        self.at = self.text.len();
                        return Err(Unterminated(start));
                    }
                }
            } else {
                return Ok(());
            }
        }
    }

    /// From after the opening quote to after the closing one.
    fn quoted(&self, mut at: usize, quote: u8, escapes: bool) -> Option<usize> {
        loop {
            at = self.skip_while(at, |b| b != quote && !(escapes && b == b'\\'));
            if at >= self.text.len() {
                return None;
            }
            if self.byte(at) == quote && self.byte(at + 1) != quote {
                return Some(at + 1);
            }
            at += 2;
        }
    }

    pub fn next(&mut self) -> Result<Option<Token>, Unterminated> {
        let before = self.at;
        self.skip_blank()?;
        let start = self.at;
        if start >= self.text.len() {
            return Ok(None);
        }
        let after = |at| self.byte(at);
        let first = after(start);
        let prefix = match first {
            b'\'' | b'"' => Some(0),
            b'e' | b'E' | b'b' | b'B' | b'x' | b'X' | b'n' | b'N' if after(start + 1) == b'\'' => {
                Some(1)
            }
            b'u' | b'U' if after(start + 1) == b'&' && matches!(after(start + 2), b'\'' | b'"') => {
                Some(2)
            }
            _ => None,
        };
        let continues = first == b'\''
            && self.escaped == Some(before)
            && self.text[before..start].contains(['\n', '\r']);
        let mut escaped = None;
        let (kind, end) = if let Some(prefix) = prefix {
            let quote = after(start + prefix);
            let escapes = continues || matches!(first, b'e' | b'E');
            let end = self.quoted(start + prefix + 1, quote, escapes);
            let Some(end) = end else {
                self.at = self.text.len();
                return Err(Unterminated(start));
            };
            escaped = escapes.then_some(end);
            let kind = match quote {
                b'"' => Kind::Quoted,
                _ => Kind::Text,
            };
            (kind, end)
        } else if starts_name(first) {
            (Kind::Word, self.skip_while(start, in_name))
        } else if first == b'$' && after(start + 1).is_ascii_digit() {
            let end = self.skip_while(start + 1, |b| b.is_ascii_digit());
            (Kind::Param, end)
        } else if let Some(tag) = self.dollar_tag(start) {
            let body = start + tag.len();
            let Some(length) = self.text[body..].find(tag) else {
                self.at = self.text.len();
                return Err(Unterminated(start));
            };
            (Kind::Dollar, body + length + tag.len())
        } else if first.is_ascii_digit() || (first == b'.' && after(start + 1).is_ascii_digit()) {
            (Kind::Number, self.number(start))
        } else {
            let rest = &self.text.as_bytes()[start..];
            let long = SYMBOLS.iter().any(|s| rest.starts_with(s.as_bytes()));
            (Kind::Symbol, start + 1 + usize::from(long))
        };
        self.escaped = escaped;
        self.at = end;
        Ok(Some(Token { kind, start, end }))
    }

    fn dollar_tag(&self, start: usize) -> Option<&'t str> {
        if self.byte(start) != b'$' {
            return None;
        }
        let mut end = start + 1;
        if starts_name(self.byte(end)) {
            end = self.skip_while(end, |b| in_name(b) && b != b'$');
        }
        (self.byte(end) == b'$').then(|| &self.text[start..=end])
    }

    fn number(&self, start: usize) -> usize {
        let digits = |at| self.skip_while(at, |b| b.is_ascii_alphanumeric() || b == b'_');
        let mut end = digits(start);
        // `1..10` is a range.
        if self.byte(end) == b'.' && self.byte(end + 1) != b'.' {
            end = digits(end + 1);
        }
        let exponent = matches!(self.byte(end.saturating_sub(1)), b'e' | b'E');
        let radix = matches!(self.byte(start + 1), b'x' | b'X');
        if exponent && !radix && matches!(self.byte(end), b'+' | b'-') {
            end = digits(end + 1);
        }
        end
    }
}

pub fn tokens(text: &str) -> Result<Vec<Token>, Unterminated> {
    let mut lexer = Lexer::new(text);
    let mut all = Vec::new();
    while let Some(token) = lexer.next()? {
        all.push(token);
    }
    Ok(all)
}

/// The line of every byte.
pub struct Lines(Vec<usize>);

impl Lines {
    pub fn new(text: &str) -> Self {
        let bytes = text.as_bytes();
        let ends = |&i: &usize| {
            bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n'))
        };
        let starts = (0..bytes.len()).filter(ends).map(|i| i + 1);
        Self(std::iter::once(0).chain(starts).collect())
    }

    pub fn of(&self, offset: usize) -> u32 {
        let line = self.0.partition_point(|&start| start <= offset);
        u32::try_from(line).unwrap_or(u32::MAX).max(1)
    }
}

/// Where a text is in the file. Text in a string constant is shorter than in the file, since
/// `''` stands for one quote.
#[derive(Debug, Clone, Default)]
pub struct Place {
    outer: Option<Rc<Place>>,
    /// Offsets in the text and in the outer one. What follows has the same distance.
    points: Vec<(usize, usize)>,
}

impl Place {
    pub fn inside(outer: &Rc<Place>, points: Vec<(usize, usize)>) -> Rc<Self> {
        Rc::new(Self {
            outer: Some(outer.clone()),
            points,
        })
    }

    pub fn at(&self, offset: usize) -> usize {
        let index = self.points.partition_point(|(inner, _)| *inner <= offset);
        let offset = match index.checked_sub(1).map(|i| self.points[i]) {
            Some((inner, outer)) => outer + (offset - inner),
            None => offset,
        };
        self.outer.as_ref().map_or(offset, |outer| outer.at(offset))
    }
}

/// The value of a string constant, and which offset of it is where in the token.
pub fn decode(token: &str) -> Option<(String, Vec<(usize, usize)>)> {
    if token.starts_with('$') {
        let tag = token.get(1..)?.find('$')? + 2;
        let value = token.get(tag..token.len().checked_sub(tag)?)?;
        return Some((value.to_owned(), vec![(0, tag)]));
    }
    let (escapes, start) = match token.as_bytes() {
        [b'\'', ..] => (false, 1),
        [b'e' | b'E', b'\'', ..] => (true, 2),
        _ => return None,
    };
    let inner = token.get(start..token.len().checked_sub(1)?)?;
    let mut value = String::new();
    let mut points = vec![(0, start)];
    let mut rest = inner;
    while let Some(at) = rest.find(['\'', '\\']) {
        value.push_str(&rest[..at]);
        let found = &rest[at..];
        let length = match found.as_bytes() {
            [b'\'', b'\'', ..] => {
                value.push('\'');
                2
            }
            [b'\\', _, ..] if escapes => {
                let (c, length) = escape(found)?;
                value.push(c);
                length
            }
            _ => {
                value.push('\\');
                1
            }
        };
        rest = found.get(length..)?;
        points.push((value.len(), start + inner.len() - rest.len()));
    }
    value.push_str(rest);
    Some((value, points))
}

/// The character that a backslash and what follows stand for, and their length.
fn escape(text: &str) -> Option<(char, usize)> {
    let c = text[1..].chars().next()?;
    let number = |start: usize, most: usize, radix: u32| {
        let digits = text[start..].chars().take(most);
        let length = digits.take_while(|c| c.is_digit(radix)).count();
        let value = u32::from_str_radix(&text[start..start + length], radix).ok()?;
        Some((char::from_u32(value)?, start + length))
    };
    match c {
        'n' => Some(('\n', 2)),
        't' => Some(('\t', 2)),
        'r' => Some(('\r', 2)),
        'b' => Some(('\u{8}', 2)),
        'f' => Some(('\u{c}', 2)),
        '0'..='7' => number(1, 3, 8).filter(|(c, _)| c.is_ascii()),
        'x' => number(2, 2, 16).filter(|(c, _)| c.is_ascii()),
        'u' => number(2, 4, 16),
        'U' => number(2, 8, 16),
        other => Some((other, 1 + other.len_utf8())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<&str> {
        let all = tokens(text).unwrap();
        all.iter().map(|t| t.of(text)).collect()
    }

    #[test]
    fn tokens_end_where_postgresql_ends_them() {
        for (text, expected) in [
            ("a--b\rc/* /* */ x */d", &["a", "c", "d"][..]),
            (
                "$$a;'$$ $x$ $$ $x$ $1 a$b$c",
                &["$$a;'$$", "$x$ $$ $x$", "$1", "a$b$c"],
            ),
            (
                "'a''b' E'\\'' U&\"x\" \"a\"\"b\"",
                &["'a''b'", "E'\\''", "U&\"x\"", "\"a\"\"b\""],
            ),
            ("E'a'\n'\\'b' 'c\\'", &["E'a'", "'\\'b'", "'c\\'"]),
            (
                "1..10 1.5 .5e-3 0x1F a.b",
                &["1", "..", "10", "1.5", ".5e-3", "0x1F", "a", ".", "b"],
            ),
            (
                "a:=b::c<<d>>",
                &["a", ":=", "b", "::", "c", "<<", "d", ">>"],
            ),
            ("名稱 é", &["名稱", "é"]),
        ] {
            assert_eq!(split(text), expected, "{text}");
        }
        for (text, at) in [
            ("a 'b", 2),
            ("/* /* */", 0),
            ("x $a$ $b$", 2),
            ("\"é", 0),
            ("E'\\'", 0),
            ("'a\\", 0),
            ("E'a\\", 0),
        ] {
            assert_eq!(tokens(text), Err(Unterminated(at)), "{text}");
        }
    }

    #[test]
    fn constants_know_where_each_character_was() {
        let (value, points) = decode("E'a\\n''\\u00e9z'").unwrap();
        assert_eq!(value, "a\n'éz");
        let place = Place {
            outer: None,
            points,
        };
        let at = |c| place.at(value.find(c).unwrap());
        assert_eq!(
            (at('a'), at('\n'), at('\''), at('é'), at('z')),
            (2, 3, 5, 7, 13)
        );
        assert_eq!(decode("$x$a$x$").unwrap().0, "a");
        assert_eq!(decode("'a\\b'").unwrap().0, "a\\b");
        assert!(decode("U&'a'").is_none() && decode("E'\\xff'").is_none());
        assert!(decode("$").is_none() && decode("'").is_none());
    }
}
