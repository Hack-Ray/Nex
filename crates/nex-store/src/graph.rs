/// The analyzer supplies the rules for its database and collation.
pub trait DatabaseRules {
    fn kind(&self) -> &str;
    fn default_schema(&self) -> &str;
    fn normalize(&self, identifier: &str) -> String;

    /// Whether names may be looked up in any case. Override it with `false` when that
    /// is not certain; lookups then compare exactly.
    fn folds_case(&self) -> bool {
        self.normalize("A") == self.normalize("a")
    }

    /// Whether the database itself has a procedure with this normalized name. A call of it
    /// is no gap when no source defines one.
    fn is_system_procedure(&self, _name: &str) -> bool {
        false
    }
}

/// Snapshots do not keep rules, but names in PostgreSQL need more of them than others:
/// quotes decide about case, and functions differ by their parameters.
pub const POSTGRESQL: &str = "postgresql";

/// The name that PostgreSQL stores: ASCII letters in lower case unless it is quoted, and
/// never more than 63 bytes.
pub fn fold_postgresql(name: &str, quoted: bool) -> String {
    let mut end = name.len().min(63);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    match quoted {
        true => name[..end].to_owned(),
        false => name[..end].to_ascii_lowercase(),
    }
}

/// Snapshots keep names but not the rules, so lookups can only fold by Unicode. That is
/// safe for a name when the rules treat all its letters in the same way. Turkish
/// collations, for example, disagree about the letter i and are then compared exactly.
fn folds_like_unicode(rules: &dyn DatabaseRules, name: &str) -> bool {
    let upper = name.to_uppercase();
    rules.normalize(&upper) == upper.to_lowercase() && rules.normalize(name) == name.to_lowercase()
}

/// Open vocabularies let new languages and database engines share the same graph.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Object {
    pub source: String,
    pub language: String,
    pub kind: String,
    pub(crate) default_schema: String,
    pub(crate) folds_case: bool,
    pub database_kind: String,
    pub database: String,
    pub schema: String,
    pub name: String,
}

impl Object {
    pub fn code(source: &str, language: &str, kind: &str, name: &str) -> Self {
        Self {
            source: source.into(),
            language: language.into(),
            kind: kind.into(),
            default_schema: String::new(),
            folds_case: false,
            database_kind: String::new(),
            database: String::new(),
            schema: String::new(),
            name: name.into(),
        }
    }

    /// Code that other programs import by the name of its package.
    pub fn packaged(source: &str, language: &str, kind: &str, package: &str, name: &str) -> Self {
        Self {
            schema: package.into(),
            ..Self::code(source, language, kind, name)
        }
    }

    pub fn database(
        source: &str,
        rules: &dyn DatabaseRules,
        database: &str,
        schema: Option<&str>,
        kind: &str,
        name: &str,
    ) -> Self {
        let default_schema = rules.normalize(rules.default_schema());
        let schema = schema.map_or_else(|| default_schema.clone(), |s| rules.normalize(s));
        let name = rules.normalize(name);
        Self {
            source: source.into(),
            language: String::new(),
            kind: kind.into(),
            folds_case: rules.folds_case()
                && [&default_schema, &schema, &name]
                    .iter()
                    .all(|part| folds_like_unicode(rules, part)),
            default_schema,
            database_kind: rules.kind().into(),
            database: rules.normalize(database),
            schema,
            name,
        }
    }

    /// `schema` and `name` are plain identifiers. Without a schema the default one is meant.
    pub fn matches_name(&self, schema: Option<&str>, name: &str) -> bool {
        if self.database_kind.is_empty() {
            return schema.is_none() && self.name == name;
        }
        let schema = schema.unwrap_or(&self.default_schema);
        if self.folds_case {
            self.schema.to_lowercase() == schema.to_lowercase()
                && self.name.to_lowercase() == name.to_lowercase()
        } else {
            self.schema == schema && (self.name == name || self.base_name() == name)
        }
    }

    /// Without the parameters that tell PostgreSQL functions with the same name apart.
    pub fn base_name(&self) -> &str {
        let kinds = ["function", "procedure", "aggregate"];
        let is_routine = self.database_kind == POSTGRESQL && kinds.contains(&&*self.kind);
        let end = self.name.rfind('(').filter(|_| self.name.ends_with(')'));
        match end {
            Some(end) if is_routine => &self.name[..end],
            _ => &self.name,
        }
    }

    /// Give the function these parameters.
    pub fn with_parameters(mut self, types: &[String]) -> Self {
        self.name = format!("{}({})", self.name, types.join(","));
        self
    }

    /// Escaping each component prevents names containing separators from aliasing.
    pub fn id(&self) -> String {
        [
            &self.source,
            &self.language,
            &self.kind,
            &self.database_kind,
            &self.database,
            &self.schema,
            &self.name,
        ]
        .map(|s| s.replace('%', "%25").replace(':', "%3A"))
        .join(":")
    }
}

/// A resolved reference. Each source location is independent evidence.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub file: String,
    pub line: u32,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Gap {
    pub from: String,
    pub reference: String,
    pub file: String,
    pub line: u32,
    /// IDs of the objects that the reference can mean, as far as they are known.
    pub candidates: Vec<String>,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Graph {
    pub objects: Vec<Object>,
    pub edges: Vec<Edge>,
    pub gaps: Vec<Gap>,
}
