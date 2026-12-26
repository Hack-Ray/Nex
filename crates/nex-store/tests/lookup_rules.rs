//! Lookup by name must never pick an object that the database itself would not pick.

use nex_store::{initialize, latest, publish, DatabaseRules, Graph, Object};
use std::{env, fs, process};

struct Rules {
    schema: &'static str,
    normalize: fn(&str) -> String,
}

impl DatabaseRules for Rules {
    fn kind(&self) -> &str {
        "sqlserver"
    }
    fn default_schema(&self) -> &str {
        self.schema
    }
    fn normalize(&self, id: &str) -> String {
        (self.normalize)(id)
    }
}

const USUAL: Rules = Rules {
    schema: "dbo",
    normalize: |id| id.to_lowercase(),
};
/// Folds A-Z like the others, except that I and i are different letters.
const TURKISH: Rules = Rules {
    schema: "dbo",
    normalize: |id| id.replace('I', "ı").replace('İ', "i").to_lowercase(),
};

fn table(rules: &Rules, name: &str) -> Object {
    Object::database("db", rules, "", None, "table", name)
}

#[test]
fn given_collation_that_disagrees_with_unicode_then_compare_that_name_exactly() {
    // In this collation ITEMS is another object than items.
    let items = table(&TURKISH, "items");
    assert!(items.matches_name(None, "items"));
    assert!(!items.matches_name(None, "ITEMS"));
    assert!(!table(&TURKISH, "ITEMS").matches_name(None, "items"));
    // Names without the special letter are certain and keep folding.
    assert!(table(&TURKISH, "Orders").matches_name(Some("DBO"), "ORDERS"));
    assert!(table(&USUAL, "items").matches_name(None, "ITEMS"));
    assert!(table(&USUAL, "Örder").matches_name(None, "ÖRDER"));
}

#[test]
fn given_name_with_dots_then_schema_and_name_are_separate() {
    let odd = table(&USUAL, "Order.Lines");
    assert!(odd.matches_name(Some("dbo"), "order.lines"));
    assert!(odd.matches_name(None, "Order.Lines"));
    assert!(!odd.matches_name(Some("dbo.Order"), "Lines"));
}

#[test]
fn given_two_default_schemas_for_one_object_when_published_then_keep_only_what_both_confirm() {
    let sales = Rules {
        schema: "sales",
        ..USUAL
    };
    let exact = Rules {
        normalize: |id| id.to_owned(),
        ..USUAL
    };
    let named = |rules: &Rules| Object::database("db", rules, "", Some("dbo"), "table", "orders");
    let root = env::temp_dir().join(format!("nex-lookup-{}", process::id()));
    fs::create_dir(&root).unwrap();
    initialize(&root).unwrap();
    let store = |objects: Vec<Object>| {
        let graph = Graph {
            objects,
            ..Graph::default()
        };
        publish(&root, &graph, || false).unwrap().unwrap();
        let mut objects = latest(&root).unwrap().1.objects;
        assert_eq!(objects.len(), 1);
        objects.remove(0)
    };
    for objects in [
        vec![named(&USUAL), named(&sales)],
        vec![named(&sales), named(&USUAL), named(&sales)],
    ] {
        let merged = store(objects);
        assert!(merged.matches_name(Some("DBO"), "Orders"));
        // Nobody knows which schema an unqualified name means any more.
        assert!(!merged.matches_name(None, "Orders"));
    }
    let merged = store(vec![named(&USUAL), named(&exact)]);
    assert!(merged.matches_name(None, "orders"));
    assert!(!merged.matches_name(None, "Orders"));
    fs::remove_dir_all(root).unwrap();
}
