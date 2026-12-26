/// The analyzer supplies the rules for its database and collation.
pub trait DatabaseRules {
    fn kind(&self) -> &str;
    fn default_schema(&self) -> &str;
    fn normalize(&self, identifier: &str) -> String;

    /// Override for custom collations that must use exact snapshot lookup.
    fn folds_case(&self) -> bool {
        self.normalize("A") == self.normalize("a")
    }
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
            default_schema: rules.normalize(rules.default_schema()),
            folds_case: rules.folds_case(),
            database_kind: rules.kind().into(),
            database: rules.normalize(database),
            schema: rules.normalize(schema.unwrap_or_else(|| rules.default_schema())),
            name: rules.normalize(name),
        }
    }

    pub fn matches_name(&self, input: &str) -> bool {
        if self.database_kind.is_empty() {
            return self.name == input;
        }
        let (schema, name) = input
            .rsplit_once('.')
            .unwrap_or((&self.default_schema, input));
        if self.folds_case {
            self.schema.to_lowercase() == schema.to_lowercase()
                && self.name.to_lowercase() == name.to_lowercase()
        } else {
            self.schema == schema && self.name == name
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
