/// The analyzer supplies the rules for its database and collation.
pub trait DatabaseRules {
    fn kind(&self) -> &str;
    fn default_schema(&self) -> &str;
    fn normalize(&self, identifier: &str) -> String;
}

/// Open vocabularies let new languages and database engines share the same graph.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Object {
    pub source: String,
    pub language: String,
    pub kind: String,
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
            database_kind: String::new(),
            database: String::new(),
            schema: String::new(),
            name: name.into(),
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
        Self {
            source: source.into(),
            language: String::new(),
            kind: kind.into(),
            database_kind: rules.kind().into(),
            database: rules.normalize(database),
            schema: rules.normalize(schema.unwrap_or_else(|| rules.default_schema())),
            name: rules.normalize(name),
        }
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
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Graph {
    pub objects: Vec<Object>,
    pub edges: Vec<Edge>,
    pub gaps: Vec<Gap>,
}
