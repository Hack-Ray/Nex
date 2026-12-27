//! Text that the code puts together from constants, with the source line of each of its lines.

/// A file by its index, and a line in it.
pub type Place = (usize, u32);

/// Much longer than any SQL that a program puts together.
const MAX_JOINED: usize = 1024 * 1024;
/// Enough of an unknown text to tell SQL and the start of a URL.
const START: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Text {
    /// Lines end with LF.
    pub value: String,
    /// One for each line.
    pub places: Vec<Place>,
    /// Otherwise only the start is known.
    pub whole: bool,
}

impl Text {
    /// All of it is at one place.
    pub fn at(value: impl Into<String>, place: Place) -> Self {
        let value = value.into();
        let lines = value.matches('\n').count() + 1;
        Self {
            value,
            places: vec![place; lines],
            whole: true,
        }
    }

    pub fn unknown() -> Self {
        Self {
            whole: false,
            ..Self::at("", (0, 1))
        }
    }

    /// The value of a literal. `raw` is what stands between its quotes, from `line` on.
    pub fn literal(value: &str, raw: &str, is_raw: bool, (file, line): Place) -> Self {
        let value = value.replace("\r\n", "\n").replace('\r', "\n");
        let lines = literal_lines(raw, is_raw, line);
        if lines.len() != value.matches('\n').count() + 1 {
            // A line end is written in an unusual way, such as `\x0a`.
            return Self::at(value, (file, line));
        }
        Self {
            value,
            places: lines.into_iter().map(|line| (file, line)).collect(),
            whole: true,
        }
    }

    fn cut(mut self) -> Self {
        let mut end = self.value.len().min(START);
        while !self.value.is_char_boundary(end) {
            end -= 1;
        }
        self.value.truncate(end);
        self.places.truncate(self.value.matches('\n').count() + 1);
        self.whole = false;
        self
    }

    pub fn join(mut self, other: &Self) -> Self {
        if !self.whole {
            return self;
        }
        if self.value.len() + other.value.len() > MAX_JOINED {
            return self.cut();
        }
        // The line where both meet belongs to the first one that says something in it.
        let blank = |c: char| c != '\n' && c.is_whitespace();
        let before = self.value.trim_end_matches(blank);
        if (before.is_empty() || before.ends_with('\n')) && !other.value.is_empty() {
            self.places.pop();
            self.places.push(other.places[0]);
        }
        self.value.push_str(&other.value);
        self.places.extend(&other.places[1..]);
        match other.whole {
            true => self,
            false => self.cut(),
        }
    }

    pub fn trim(&self, start: bool, end: bool) -> Self {
        let mut value = self.value.as_str();
        let mut places = self.places.as_slice();
        if start {
            let rest = value.trim_start();
            places = &places[value[..value.len() - rest.len()].matches('\n').count()..];
            value = rest;
        }
        if end && self.whole {
            value = value.trim_end();
            places = &places[..=value.matches('\n').count()];
        }
        Self {
            value: value.to_owned(),
            places: places.to_vec(),
            whole: self.whole,
        }
    }

    /// Without the indentation that all lines have.
    pub fn dedent(&self) -> Self {
        let blank = |c: char| c == ' ' || c == '\t';
        let lines = self
            .value
            .split('\n')
            .filter(|line| !line.trim().is_empty());
        let mut margin: Option<&str> = None;
        for line in lines {
            let own = &line[..line.len() - line.trim_start_matches(blank).len()];
            margin = Some(margin.map_or(own, |known| {
                let pairs = known.bytes().zip(own.bytes());
                &own[..pairs.take_while(|(a, b)| a == b).count()]
            }));
        }
        let margin = margin.unwrap_or_default();
        self.map(|value| {
            let lines = value
                .split('\n')
                .map(|line| line.strip_prefix(margin).unwrap_or(""));
            lines.collect::<Vec<_>>().join("\n")
        })
    }

    /// With something in front of each line that is not blank.
    pub fn indent(&self, prefix: &str) -> Self {
        if prefix.contains('\n') || self.value.len() * (prefix.len() + 1) > MAX_JOINED {
            return Self::unknown();
        }
        let line = |line: &str| match line.trim().is_empty() {
            true => line.to_owned(),
            false => format!("{prefix}{line}"),
        };
        self.map(|value| value.split('\n').map(line).collect::<Vec<_>>().join("\n"))
    }

    /// `None` when lines would change or not everything is known.
    pub fn replace(&self, from: &str, to: &str) -> Option<Self> {
        let same = self.whole && !from.is_empty() && !from.contains('\n') && !to.contains('\n');
        let length = || self.value.len() + self.value.matches(from).count() * to.len();
        let same = same && length() <= MAX_JOINED;
        same.then(|| Self {
            value: self.value.replace(from, to),
            ..self.clone()
        })
    }

    pub fn map(&self, change: impl Fn(&str) -> String) -> Self {
        Self {
            value: change(&self.value),
            ..self.clone()
        }
    }

    /// Whether it can hardly be anything but SQL that uses a table or procedure.
    pub fn is_statement(&self) -> bool {
        let mut words = self.value.split_whitespace();
        let first = words.next().unwrap_or_default();
        // `Select an order from the list` is a sentence.
        let one_case = [first.to_uppercase(), first.to_lowercase()].contains(&first.to_owned());
        let has = |word: &str| {
            let mut words = self.value.split_whitespace();
            words.any(|w| w.eq_ignore_ascii_case(word))
        };
        one_case
            && match first.to_ascii_lowercase().as_str() {
                "select" | "delete" => has("from"),
                "insert" | "merge" => has("into"),
                "update" => has("set"),
                "with" => has("as") && has("select"),
                "copy" | "truncate" => first == first.to_uppercase(),
                _ => false,
            }
    }

    /// Whether it starts like a statement.
    pub fn is_sql(&self) -> bool {
        const FIRST: [&str; 15] = [
            "select", "insert", "update", "delete", "with", "call", "create", "alter", "drop",
            "truncate", "merge", "copy", "exec", "execute", "refresh",
        ];
        let mut rest = self.value.as_str();
        loop {
            rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
            if let Some(comment) = rest.strip_prefix("--") {
                rest = comment
                    .split_once(['\r', '\n'])
                    .map_or("", |(_, tail)| tail);
            } else if let Some(comment) = rest.strip_prefix("/*") {
                let Some(tail) = after_block_comment(comment) else {
                    return false;
                };
                rest = tail;
            } else {
                break;
            }
        }
        let first = rest
            .split(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric() && c != '_' && c != '$')
            .next()
            .unwrap_or_default();
        FIRST.iter().any(|word| first.eq_ignore_ascii_case(word))
    }
}

/// Both PostgreSQL and SQL Server allow nested block comments.
fn after_block_comment(mut rest: &str) -> Option<&str> {
    let mut depth = 1usize;
    loop {
        rest = &rest[rest.find(['/', '*'])?..];
        if let Some(tail) = rest.strip_prefix("*/") {
            depth -= 1;
            if depth == 0 {
                return Some(tail);
            }
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("/*") {
            depth += 1;
            rest = tail;
        } else {
            rest = &rest[1..];
        }
    }
}

/// The source line of every line of the value.
fn literal_lines(raw: &str, is_raw: bool, mut line: u32) -> Vec<u32> {
    let mut lines = vec![line];
    let bytes = raw.as_bytes();
    let mut at = 0;
    let mut is_empty = true;
    let mut after_return = false;
    while at < bytes.len() {
        let was_return = std::mem::take(&mut after_return);
        let ends = |at: usize| match bytes.get(at) {
            Some(b'\r') if bytes.get(at + 1) == Some(&b'\n') => 2,
            Some(b'\r' | b'\n') => 1,
            _ => 0,
        };
        let end = ends(at);
        if end > 0 {
            at += end;
            line += 1;
            lines.push(line);
            is_empty = true;
            continue;
        }
        if bytes[at] != b'\\' || is_raw {
            at += 1;
            is_empty = false;
            continue;
        }
        let end = ends(at + 1);
        if end > 0 {
            // The value goes on in the next line.
            at += 1 + end;
            line += 1;
            if is_empty {
                *lines.last_mut().expect("there is a first line") = line;
            }
            continue;
        }
        match bytes.get(at + 1) {
            Some(b'n') if was_return => {}
            Some(letter @ (b'n' | b'r')) => {
                after_return = *letter == b'r';
                lines.push(line);
            }
            _ => is_empty = false,
        }
        at += 2;
    }
    lines
}

/// What stands for a part of a format, by its position or name.
pub enum Field<'t> {
    Position(usize),
    Name(&'t str),
}

/// `str.format`. `None` in the result of `field` stands for an unknown value.
pub fn format(text: &Text, mut field: impl FnMut(Field) -> Option<Text>) -> Text {
    let mut next = 0;
    fill(text, |rest| {
        let first = rest.chars().next()?;
        if !matches!(first, '{' | '}') {
            return None;
        }
        if rest[1..].starts_with(first) {
            return Some((2, Some(first.to_string().into())));
        }
        let end = rest.find('}').unwrap_or(0);
        if first == '}' || end == 0 {
            return Some((rest.len(), None));
        }
        let name = &rest[1..end];
        let value = match name {
            "" => {
                next += 1;
                field(Field::Position(next - 1))
            }
            _ if name.bytes().all(|b| b.is_ascii_digit()) => {
                name.parse().ok().and_then(|at| field(Field::Position(at)))
            }
            // Attributes, indexes and formats.
            _ if name.contains(['.', '[', ':', '!', '{']) => None,
            _ => field(Field::Name(name)),
        };
        Some((end + 1, value.map(Part::Text)))
    })
}

/// The `%` operator.
pub fn percent(text: &Text, mut field: impl FnMut(Field) -> Option<Text>) -> Text {
    let mut next = 0;
    fill(text, |rest| {
        let rest = rest.strip_prefix('%')?;
        if rest.starts_with('%') {
            return Some((2, Some("%".to_owned().into())));
        }
        if rest.starts_with(['s', 'd']) {
            next += 1;
            return Some((2, field(Field::Position(next - 1)).map(Part::Text)));
        }
        let named = rest.strip_prefix('(').and_then(|r| r.split_once(')'));
        match named {
            Some((name, after)) if after.starts_with(['s', 'd']) => {
                let value = field(Field::Name(name)).map(Part::Text);
                Some((name.len() + 4, value))
            }
            _ => Some((rest.len() + 1, None)),
        }
    })
}

enum Part {
    Text(Text),
    Plain(String),
}

impl From<String> for Part {
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}

/// Replace parts of the text. `part` gets what is left of it and returns the length of the
/// part and what stands there instead, if that is known.
fn fill(text: &Text, mut part: impl FnMut(&str) -> Option<(usize, Option<Part>)>) -> Text {
    let mut done = Text::at("", text.places[0]);
    let (mut start, mut at) = (0, 0);
    // The place of the next piece.
    let mut line = 0;
    let mut piece = |from: usize, to: usize| {
        let value = text.value[from..to].to_owned();
        let count = value.matches('\n').count();
        let places = text.places[line..=line + count].to_vec();
        line += count;
        Text {
            places,
            value,
            whole: true,
        }
    };
    while at < text.value.len() {
        // Every part starts with one of these.
        let Some(found) = text.value[at..].find(['%', '{', '}']) else {
            break;
        };
        at += found;
        let Some((length, value)) = part(&text.value[at..]) else {
            at += 1;
            continue;
        };
        done = done.join(&piece(start, at));
        let place = piece(at, at).places[0];
        let is_known = value.is_some();
        done = done.join(&match value {
            Some(Part::Text(value)) => value,
            Some(Part::Plain(value)) => Text::at(value, place),
            None => Text::unknown(),
        });
        if !is_known || !done.whole {
            return done;
        }
        // A name can have line ends too.
        piece(at, at + length);
        at += length;
        start = at;
    }
    let mut done = done.join(&piece(start, text.value.len()));
    done.whole &= text.whole;
    done
}
