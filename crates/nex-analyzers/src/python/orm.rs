//! Keep model identity through imports, assignments and query chains. Only the table
//! and direction go to the SQL analyzer. A statement builder alone runs no query.

use super::calls::Call;
use super::libraries::Dialect;
use super::solve::Key;
use super::value::{Id, Own, Ty, Value};
use super::walk::Walker;
use ruff_python_ast::Expr;
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    Model(Id),
    Table(Rc<str>),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Orm {
    Metadata(Option<Rc<str>>),
    Base(Option<Rc<str>>),
    Table(Rc<str>),
    Manager(Id),
    Query(Target, Dialect),
    Statement(Target, bool),
}

impl Orm {
    fn value(self) -> Value {
        Ty::Orm(self).into()
    }
}

fn single(value: &Value) -> Option<&Ty> {
    let [ty] = value.iter().as_slice() else {
        return None;
    };
    Some(ty)
}

fn target(ty: &Ty) -> Option<Target> {
    match ty {
        Ty::Class(id, _) | Ty::Instance(id, _) => Some(Target::Model(*id)),
        Ty::Orm(Orm::Table(table)) => Some(Target::Table(table.clone())),
        _ => None,
    }
}

fn identifier(name: &str) -> Option<String> {
    if name.is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    Some(format!("\"{}\"", name.replace('"', "\"\"")))
}

fn table(name: &str, schema: Option<&str>) -> Option<String> {
    let name = identifier(name)?;
    match schema {
        Some(schema) => Some(format!("{}.{name}", identifier(schema)?)),
        None => Some(name),
    }
}

fn relationship_lookup(key: &str) -> bool {
    let Some((_, suffix)) = key.split_once("__") else {
        return false;
    };
    // A single field lookup such as total__gte doesn't follow a relationship.
    !matches!(
        suffix,
        "exact"
            | "iexact"
            | "contains"
            | "icontains"
            | "in"
            | "gt"
            | "gte"
            | "lt"
            | "lte"
            | "startswith"
            | "istartswith"
            | "endswith"
            | "iendswith"
            | "range"
            | "isnull"
            | "regex"
            | "iregex"
            | "date"
            | "year"
            | "month"
            | "day"
            | "week"
            | "week_day"
            | "hour"
            | "minute"
            | "second"
    )
}

impl<'a> Walker<'_, 'a> {
    fn field(&mut self, id: Id, name: &'static str) -> Option<Value> {
        let field = self.known(Key::Attribute(id, name));
        let declared = self.project.index.classes[id].own.contains(name);
        (declared || !field.is_empty()).then_some(field)
    }

    fn django_table(&mut self, id: Id) -> Option<String> {
        let mut app = None;
        if let Some(meta) = self.field(id, "Meta") {
            let Ty::Class(meta, _) = single(&meta)? else {
                return None;
            };
            if let Some(name) = self.field(*meta, "db_table") {
                return identifier(&self.constant(&name)?);
            }
            if let Some(label) = self.field(*meta, "app_label") {
                app = Some(self.constant(&label)?);
            }
            if self.field(*meta, "abstract").is_some() || self.field(*meta, "proxy").is_some() {
                return None;
            }
        }
        let model = &self.project.index.classes[id];
        let module = &self.project.files[model.file].module;
        let app = app.as_deref().or_else(|| {
            let parts = module.split('.');
            let mut last = None;
            for part in parts {
                if part == "models" {
                    return last;
                }
                last = Some(part);
            }
            None
        })?;
        let name = model.name.rsplit('.').next()?.to_lowercase();
        identifier(&format!("{app}_{name}"))
    }

    fn alchemy_table(&mut self, id: Id) -> Option<String> {
        if let Some(explicit) = self.field(id, "__table__") {
            let Ty::Orm(Orm::Table(name)) = single(&explicit)? else {
                return None;
            };
            return Some(name.to_string());
        }
        let name = self.field(id, "__tablename__")?;
        let name = self.constant(&name)?;
        let order = self.state.order(id);
        let args = order
            .classes
            .iter()
            .find_map(|&class| self.field(class, "__table_args__"));
        if let Some(args) = args {
            let options = match single(&args)? {
                Ty::Tuple(parts) => single(parts.last()?)?,
                other => other,
            };
            let Ty::Map(options) = options else {
                return None;
            };
            if !options.rest.is_empty() {
                return None;
            }
            if let Some(schema) = options.named.get("schema") {
                if single(schema) != Some(&Ty::None) {
                    return table(&name, Some(&self.constant(schema)?));
                }
            }
        }
        for &class in &order.classes {
            if let Some(metadata) = self.field(class, "metadata") {
                let Ty::Orm(Orm::Metadata(schema)) = single(&metadata)? else {
                    return None;
                };
                return table(&name, schema.as_deref());
            }
        }
        let mut default = None;
        for base in &order.foreign {
            match base {
                Ty::Orm(Orm::Base(schema)) if default.is_none() => default = Some(schema),
                Ty::Orm(Orm::Base(_)) | Ty::Unknown | Ty::Anything => return None,
                _ => {}
            }
        }
        table(&name, default.and_then(|schema| schema.as_deref()))
    }

    fn orm_access(
        &mut self,
        target: &Target,
        dialect: &Dialect,
        write: bool,
        name: &str,
        line: u32,
    ) {
        let resolved = match target {
            Target::Table(name) => Some(name.to_string()),
            Target::Model(id) => {
                let order = self.state.order(*id);
                self.found
                    .read
                    .extend(order.classes.iter().copied().map(Key::Bases));
                let django = order.foreign.iter().any(|ty| matches!(ty,
                    Ty::External(path) if matches!(&**path, "django.db.models.Model" | "django.db.models.base.Model")
                ));
                // A child table alone cannot describe a multi-table operation.
                // Keep the known child and flag the unresolved parent access.
                if order.classes.iter().skip(1).any(|&parent| {
                    django
                        || self.field(parent, "__tablename__").is_some()
                        || self.field(parent, "__table__").is_some()
                }) {
                    self.mapped(name, line);
                }
                if django {
                    self.django_table(*id)
                } else {
                    self.alchemy_table(*id)
                }
            }
        };
        let Some(table) = resolved else {
            self.mapped(name, line);
            return;
        };
        // As for COPY, synthesize a minimal statement for the existing binding and parser.
        let sql = if write {
            format!("INSERT INTO {table} DEFAULT VALUES")
        } else {
            format!("SELECT * FROM {table}")
        };
        self.orm_sql(dialect, sql, line);
    }

    pub fn orm_builder(&mut self, path: &str, call: &Call<'a>) -> Option<Value> {
        // The external path folds adjacent identical names (django.apps.apps).
        if matches!(
            path,
            "django.apps.get_model"
                | "django.apps.apps.get_model"
                | "django.apps.registry.apps.get_model"
        ) {
            self.mapped("get_model", call.line);
            return Some(Value::external("django.db.models.Model"));
        }
        let suffix = path.strip_prefix("sqlalchemy.")?;
        if suffix.contains('(') {
            return None;
        }
        let name = suffix.rsplit('.').next()?;
        let args = &call.arguments;
        match name {
            "declarative_base" => {
                if args.is_open {
                    return Some(Value::unknown());
                }
                let schema = match args.get(("metadata", usize::MAX)).map(|(v, _)| single(v)) {
                    Some(Some(Ty::Orm(Orm::Metadata(schema)))) => schema.clone(),
                    None | Some(Some(Ty::None)) => None,
                    _ => return Some(Value::unknown()),
                };
                Some(Orm::Base(schema).value())
            }
            "MetaData" | "Table" => {
                if args.is_open {
                    return None;
                }
                let position = if name == "MetaData" { 0 } else { usize::MAX };
                let schema: Option<Rc<str>> = match args.value("schema", position) {
                    Some(value) if single(&value) == Some(&Ty::None) => None,
                    Some(value) => Some(self.constant(&value)?.into()),
                    None => None,
                };
                if name == "MetaData" {
                    return Some(Orm::Metadata(schema).value());
                }
                let name = self.constant(&args.first_of("name", 0))?;
                let schema = match schema {
                    Some(explicit) => Some(explicit),
                    None => {
                        let metadata = args.first_of("metadata", 1);
                        let Ty::Orm(Orm::Metadata(default)) = single(&metadata)? else {
                            return None;
                        };
                        default.clone()
                    }
                };
                Some(Orm::Table(table(&name, schema.as_deref())?.into()).value())
            }
            "select" | "update" | "delete" | "insert" => {
                let values = args.positions();
                if args.is_open || values.is_empty() {
                    return None;
                }
                let mut result = Value::default();
                for value in values {
                    let target = target(single(&value)?)?;
                    result.add(Ty::Orm(Orm::Statement(target, name != "select")));
                }
                Some(result)
            }
            _ => None,
        }
    }

    pub fn execute_orm(&mut self, value: &Value, dialect: &Dialect, name: &str, line: u32) -> bool {
        let mut handled = false;
        for ty in value.iter() {
            if let Ty::Orm(Orm::Statement(target, write)) = ty {
                self.orm_access(target, dialect, *write, name, line);
                handled = true;
            }
        }
        handled
    }

    pub fn session_orm(&mut self, dialect: &Dialect, name: &str, call: &Call<'a>) -> Value {
        let key = match name {
            "get" | "get_one" => "entity",
            "bulk_insert_mappings" | "bulk_update_mappings" => "mapper",
            "add_all" => "instances",
            "bulk_save_objects" => "objects",
            _ => "instance",
        };
        if matches!(name, "get" | "get_one" | "merge")
            && (call.arguments.is_open || call.arguments.get(("options", usize::MAX)).is_some())
        {
            // Loader options may read related tables even for a single identity.
            self.mapped(name, call.line);
        }
        let mut value = call.arguments.first_of(key, 0);
        if matches!(name, "add_all" | "bulk_save_objects") {
            value = self.items(&value);
        }
        if name == "query" && call.arguments.positions().len() != 1 {
            self.mapped(name, call.line);
            return Value::external("sqlalchemy.orm.Query()");
        }
        value.each(|ty| {
            let Some(target) = target(ty) else {
                self.mapped(name, call.line);
                return Value::external("sqlalchemy.orm.Query()");
            };
            if name == "query" {
                return Orm::Query(target, dialect.clone()).value();
            }
            let write = !matches!(name, "get" | "get_one" | "refresh");
            self.orm_access(&target, dialect, write, name, call.line);
            match target {
                Target::Model(id) if matches!(name, "get" | "get_one" | "merge") => {
                    Ty::Instance(id, Own::Exact).into()
                }
                _ => Value::other(),
            }
        })
    }

    // Inspect syntax without executing argument expressions a second time. In
    // particular, both Order.id == Item.id and Order.id == 1 evaluate to Other.
    fn local_operand(&mut self, expr: &'a Expr, model: &Target) -> bool {
        match expr {
            Expr::Attribute(field) => {
                let Expr::Name(owner) = &*field.value else {
                    return false;
                };
                single(&self.load(&owner.id)).and_then(target).as_ref() == Some(model)
            }
            Expr::Compare(test) => test
                .operands
                .iter()
                .all(|part| self.local_operand(part, model)),
            Expr::Name(name) => matches!(
                single(&self.load(&name.id)),
                Some(Ty::Int(_) | Ty::Text(_) | Ty::ManyTexts | Ty::None)
            ),
            Expr::NumberLiteral(_)
            | Expr::BooleanLiteral(_)
            | Expr::NoneLiteral(_)
            | Expr::StringLiteral(_) => true,
            _ => false,
        }
    }

    fn check_predicate(&mut self, model: &Target, name: &str, call: &Call<'a>) {
        let Some(args) = call.syntax else { return };
        if !matches!(
            name,
            "filter"
                | "filter_by"
                | "where"
                | "having"
                | "exclude"
                | "get"
                | "aget"
                | "aggregate"
                | "aaggregate"
                | "order_by"
                | "group_by"
                | "returning"
                | "distinct"
                | "values"
                | "values_list"
                | "update"
                | "aupdate"
        ) {
            return;
        }
        let mut expressions = args
            .args
            .iter()
            .chain(args.keywords.iter().map(|kw| &kw.value));
        if expressions.any(|expr| !self.local_operand(expr, model)) {
            self.mapped(name, call.line);
        }
    }

    pub fn orm_method(&mut self, orm: &Orm, name: &str, call: &Call<'a>) -> Value {
        let (target, dialect) = match orm {
            Orm::Table(table) if matches!(name, "select" | "insert" | "update" | "delete") => {
                return Orm::Statement(Target::Table(table.clone()), name != "select").value();
            }
            Orm::Table(_) | Orm::Metadata(_) | Orm::Base(_) => return Value::unknown(),
            Orm::Statement(target, _) => {
                self.check_predicate(target, name, call);
                if call.arguments.is_open
                    || !matches!(
                        name,
                        "filter"
                            | "filter_by"
                            | "where"
                            | "values"
                            | "returning"
                            | "order_by"
                            | "group_by"
                            | "having"
                            | "limit"
                            | "offset"
                            | "distinct"
                            | "execution_options"
                            | "with_for_update"
                    )
                {
                    self.mapped(name, call.line);
                }
                return orm.clone().value();
            }
            Orm::Manager(class) => (Target::Model(*class), None),
            Orm::Query(target, dialect) => (target.clone(), dialect.clone()),
        };
        self.check_predicate(&target, name, call);
        let crosses_relation = call.arguments.values().any(|(key, value, _)| {
            if let Some(key) = key {
                return relationship_lookup(key);
            }
            matches!(
                name,
                "order_by" | "values" | "values_list" | "only" | "defer"
            ) && self
                .constant(value)
                .is_some_and(|field| field.contains("__"))
        });
        if crosses_relation || call.arguments.is_open {
            self.mapped(name, call.line);
        }
        let method = name
            .strip_prefix('a')
            .filter(|s| {
                matches!(
                    *s,
                    "get"
                        | "create"
                        | "update"
                        | "delete"
                        | "save"
                        | "first"
                        | "last"
                        | "count"
                        | "aggregate"
                        | "exists"
                        | "get_or_create"
                        | "update_or_create"
                        | "bulk_create"
                        | "bulk_update"
                )
            })
            .unwrap_or(name);
        let reads = matches!(
            method,
            "get"
                | "get_or_create"
                | "update_or_create"
                | "first"
                | "last"
                | "count"
                | "exists"
                | "aggregate"
                | "one"
                | "one_or_none"
                | "scalar"
                | "latest"
                | "earliest"
                | "refresh_from_db"
                | "in_bulk"
        );
        let writes = matches!(
            method,
            "create"
                | "save"
                | "bulk_create"
                | "bulk_update"
                | "update"
                | "delete"
                | "get_or_create"
                | "update_or_create"
        );
        if reads {
            self.orm_access(&target, &dialect, false, name, call.line);
        }
        if writes {
            self.orm_access(&target, &dialect, true, name, call.line);
        }
        if reads || writes {
            return match target {
                Target::Model(id)
                    if matches!(
                        method,
                        "get"
                            | "first"
                            | "last"
                            | "one"
                            | "one_or_none"
                            | "latest"
                            | "earliest"
                            | "create"
                    ) =>
                {
                    Ty::Instance(id, Own::Exact).into()
                }
                _ => Value::other(),
            };
        }
        if !matches!(
            method,
            "filter"
                | "filter_by"
                | "exclude"
                | "all"
                | "order_by"
                | "distinct"
                | "values"
                | "values_list"
                | "only"
                | "defer"
                | "iterator"
                | "select_for_update"
                | "limit"
                | "offset"
                | "where"
                | "using"
        ) {
            self.mapped(name, call.line);
        }
        Orm::Query(target, dialect).value()
    }

    pub fn read_query(&mut self, value: &Value, line: u32) {
        for ty in value.iter() {
            if let Ty::Orm(Orm::Query(target, dialect)) = ty {
                self.orm_access(target, dialect, false, "query", line);
            }
        }
    }
}
