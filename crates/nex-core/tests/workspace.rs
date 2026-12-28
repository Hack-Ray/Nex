use nex_core::workspace::{Approval, Status, Workspace, LOCAL};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs, thread};

/// `<temp>/client` is the workspace; other folders are separate repositories.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("nex-core-{}-{id}", std::process::id()));
        for dir in ["client/src", "server", "database", "database2"] {
            fs::create_dir_all(path.join(dir)).unwrap();
        }
        nex_core::init(&path.join("client"), &[]).unwrap();
        Self(path)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn open(&self) -> Workspace {
        Workspace::open(&self.path("client")).unwrap()
    }

    fn config(&self) -> PathBuf {
        self.path("client/.nex/config.toml")
    }

    fn text(&self) -> String {
        fs::read_to_string(self.config()).unwrap()
    }

    fn add(&self, dir: &str, alias: &str) -> String {
        self.open()
            .add(&self.path(dir), alias, &mut granted)
            .unwrap()
            .source
            .id
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn granted(_: &Path) -> Approval {
    Approval::Granted
}

fn never(path: &Path) -> Approval {
    panic!("approval must not be requested for {}", path.display())
}

#[test]
fn given_external_source_when_added_then_saved_and_listed_with_local_project() {
    let sandbox = Sandbox::new();
    let mut asked = Vec::new();
    let change = sandbox
        .open()
        .add(&sandbox.path("client/../server"), "server", &mut |path| {
            asked.push(path.to_owned());
            Approval::Granted
        })
        .unwrap();
    assert_eq!(change.status, Status::Added);
    assert_eq!(asked.len(), 1);
    assert!(asked[0].ends_with("server") && !asked[0].to_string_lossy().contains(".."));

    let list = sandbox.open().sources().unwrap().sources;
    assert_eq!(list.len(), 2);
    assert_eq!((list[0].alias.as_str(), list[0].external), (LOCAL, false));
    assert_eq!(list[1].id, change.source.id);
    assert!(list[1].external && list[1].available);
    assert!(!list[1].path.contains(r"\\?\"));
}

#[test]
fn given_external_path_without_approval_then_nothing_is_saved() {
    let sandbox = Sandbox::new();
    let before = sandbox.text();
    for (approval, code) in [
        (Approval::Denied, "approval_denied"),
        (Approval::Unavailable, "approval_required"),
    ] {
        let error = sandbox
            .open()
            .add(&sandbox.path("server"), "server", &mut |_| approval)
            .unwrap_err();
        assert_eq!(error.code, code);
    }
    assert_eq!(sandbox.text(), before);

    let id = sandbox.add("client/src", "src");
    let before = sandbox.text();
    let error = sandbox
        .open()
        .relocate("src", &sandbox.path("server"), &mut |_| Approval::Denied)
        .unwrap_err();
    assert_eq!(error.code, "approval_denied");
    assert_eq!(sandbox.text(), before);
    assert!(before.contains(&id));
}

#[test]
fn given_internal_source_then_no_approval_and_it_moves_with_the_workspace() {
    let sandbox = Sandbox::new();
    sandbox
        .open()
        .add(&sandbox.path("client/src"), "src", &mut never)
        .unwrap();
    assert!(sandbox.text().contains(r#"path = "src""#));
    fs::rename(sandbox.path("client"), sandbox.path("moved")).unwrap();
    let list = Workspace::open(&sandbox.path("moved"))
        .unwrap()
        .sources()
        .unwrap()
        .sources;
    assert!(list[1].available && !list[1].external);
}

#[test]
fn given_same_folder_when_added_again_then_dedupe_by_real_path() {
    let sandbox = Sandbox::new();
    let id = sandbox.add("server", "server");
    let before = sandbox.text();
    let again = sandbox
        .open()
        .add(&sandbox.path("database/../server/."), "server", &mut never)
        .unwrap();
    assert_eq!(again.status, Status::Unchanged);
    assert_eq!(again.source.id, id);

    let error = sandbox
        .open()
        .add(&sandbox.path("server"), "other", &mut never)
        .unwrap_err();
    assert_eq!(error.code, "duplicate_path");
    assert!(error.message.contains("server"));

    // The project itself is already a source.
    let error = sandbox
        .open()
        .add(&sandbox.path("client"), "client", &mut never)
        .unwrap_err();
    assert_eq!(error.code, "duplicate_path");

    let error = sandbox
        .open()
        .add(&sandbox.path("database"), "SERVER", &mut never)
        .unwrap_err();
    assert_eq!(error.code, "alias_in_use");
    assert_eq!(sandbox.text(), before);
}

#[cfg(unix)]
#[test]
fn given_link_to_known_or_external_folder_then_judge_its_target() {
    use std::os::unix::fs::symlink;
    let sandbox = Sandbox::new();
    sandbox.add("server", "server");
    let link = sandbox.path("client/linked");
    symlink(sandbox.path("server"), &link).unwrap();
    let error = sandbox.open().add(&link, "linked", &mut never).unwrap_err();
    assert_eq!(error.code, "duplicate_path");

    fs::remove_file(&link).unwrap();
    symlink(sandbox.path("database"), &link).unwrap();
    let error = sandbox
        .open()
        .add(&link, "linked", &mut |_| Approval::Denied)
        .unwrap_err();
    assert_eq!(error.code, "approval_denied");
}

#[cfg(windows)]
#[test]
fn given_different_case_on_windows_then_same_source() {
    let sandbox = Sandbox::new();
    sandbox.add("server", "server");
    let error = sandbox
        .open()
        .add(&sandbox.path("SERVER"), "other", &mut never)
        .unwrap_err();
    assert_eq!(error.code, "duplicate_path");
    assert!(!sandbox.text().contains(r"\\?\"));
}

#[test]
fn given_invalid_alias_or_folder_then_reject_before_asking() {
    let sandbox = Sandbox::new();
    let before = sandbox.text();
    for alias in [
        "", "a::b", "a:b", "a b", "a\tb", "a\u{7}", "-a", "a/b", "[a]",
    ] {
        let error = sandbox
            .open()
            .add(&sandbox.path("server"), alias, &mut never)
            .unwrap_err();
        assert_eq!(error.code, "invalid_alias", "{alias:?}");
    }
    let error = sandbox
        .open()
        .add(&sandbox.path("server"), "Local", &mut never)
        .unwrap_err();
    assert_eq!(error.code, "alias_in_use");

    fs::write(sandbox.path("file"), "").unwrap();
    fs::create_dir(sandbox.path("server/.xscanner")).unwrap();
    for path in ["missing", "file", "server/.xscanner", "client/.nex"] {
        let error = sandbox
            .open()
            .add(&sandbox.path(path), "bad", &mut never)
            .unwrap_err();
        assert_eq!(error.code, "invalid_path", "{path}");
    }
    assert_eq!(sandbox.text(), before);
}

#[test]
fn given_moved_folder_when_relocated_then_keep_id_and_binding() {
    let sandbox = Sandbox::new();
    let server = sandbox.add("server", "server");
    let db = sandbox.add("database", "db");
    sandbox.open().bind("server", "db").unwrap();
    fs::rename(sandbox.path("database"), sandbox.path("elsewhere")).unwrap();
    assert!(!sandbox.open().sources().unwrap().sources[2].available);

    let change = sandbox
        .open()
        .relocate("db", &sandbox.path("elsewhere"), &mut granted)
        .unwrap();
    assert_eq!(change.status, Status::Relocated);
    assert_eq!(change.source.id, db);
    let list = sandbox.open().sources().unwrap().sources;
    assert_eq!(list[1].id, server);
    assert_eq!(list[1].database.as_deref(), Some("db"));
    assert!(list[2].available && list[2].path.ends_with("elsewhere"));

    let again = sandbox
        .open()
        .relocate("db", &sandbox.path("elsewhere"), &mut never)
        .unwrap();
    assert_eq!(again.status, Status::Unchanged);
}

#[test]
fn given_bad_relocation_then_keep_previous_settings() {
    let sandbox = Sandbox::new();
    sandbox.add("server", "server");
    sandbox.add("database", "db");
    let before = sandbox.text();
    for (alias, path, code) in [
        ("db", "server", "duplicate_path"),
        ("db", "client", "duplicate_path"),
        ("db", "missing", "invalid_path"),
        ("nope", "database2", "unknown_source"),
        (LOCAL, "database2", "local_source"),
    ] {
        let error = sandbox
            .open()
            .relocate(alias, &sandbox.path(path), &mut never)
            .unwrap_err();
        assert_eq!(error.code, code, "{alias} {path}");
    }
    assert_eq!(sandbox.text(), before);
}

#[test]
fn given_source_is_removed_then_files_stay_and_its_bindings_are_reported() {
    let sandbox = Sandbox::new();
    fs::write(sandbox.path("database/keep.sql"), "SELECT 1").unwrap();
    sandbox.add("server", "server");
    let old = sandbox.add("database", "db");
    sandbox.add("database2", "db2");
    sandbox.open().bind("server", "db").unwrap();
    sandbox.open().bind(LOCAL, "db").unwrap();
    sandbox.open().bind("db2", "server").unwrap();

    let removed = sandbox.open().remove("db").unwrap();
    assert_eq!(removed.source.unwrap().alias, "db");
    let pairs: Vec<_> = removed
        .removed_bindings
        .iter()
        .map(|b| (b.source.as_str(), b.database.as_str()))
        .collect();
    assert_eq!(pairs, [("server", "db"), (LOCAL, "db")]);
    assert_eq!(
        fs::read_to_string(sandbox.path("database/keep.sql")).unwrap(),
        "SELECT 1"
    );
    let list = sandbox.open().sources().unwrap().sources;
    assert_eq!(list.len(), 3);
    assert_eq!(list[2].database.as_deref(), Some("server"));

    // A new source never inherits the identity of a removed one.
    assert_ne!(sandbox.add("database", "db"), old);
    assert_eq!(
        sandbox.open().remove("nope").unwrap_err().code,
        "unknown_source"
    );
    assert_eq!(
        sandbox.open().remove(LOCAL).unwrap_err().code,
        "local_source"
    );
}

#[test]
fn given_binding_then_rerun_is_harmless_and_another_database_replaces_it() {
    let sandbox = Sandbox::new();
    sandbox.add("server", "server");
    sandbox.add("database", "db");
    sandbox.add("database2", "db2");
    assert_eq!(
        sandbox.open().bind("server", "db").unwrap().status,
        Status::Bound
    );
    let before = sandbox.text();
    assert_eq!(
        sandbox.open().bind("server", "db").unwrap().status,
        Status::Unchanged
    );
    assert_eq!(sandbox.text(), before);

    let change = sandbox.open().bind("server", "db2").unwrap();
    assert_eq!(change.previous.as_deref(), Some("db"));
    assert_eq!(sandbox.text().matches("[[bindings]]").count(), 1);

    for (source, database, code) in [
        ("server", "nope", "unknown_source"),
        ("nope", "db", "unknown_source"),
        ("db", "db", "self_binding"),
    ] {
        let error = sandbox.open().bind(source, database).unwrap_err();
        assert_eq!(error.code, code);
    }
}

#[test]
fn given_user_comments_and_inline_lists_when_edited_then_keep_the_rest() {
    let sandbox = Sandbox::new();
    let server = sandbox.path("server").canonicalize().unwrap();
    let server = server.to_str().unwrap().trim_start_matches(r"\\?\");
    fs::write(
        sandbox.config(),
        format!(
            "# team note\nversion = 1 # format\nbindings = []\nsources = [{{ id = \"src:a\", alias = \"server\", path = '{server}' }}]\n"
        ),
    )
    .unwrap();
    sandbox.add("database", "db");
    sandbox.open().bind("server", "db").unwrap();
    let text = sandbox.text();
    assert!(text.starts_with("# team note\nversion = 1 # format\n"));
    let list = sandbox.open().sources().unwrap().sources;
    assert_eq!(list[1].id, "src:a");
    assert_eq!(list[1].database.as_deref(), Some("db"));
    sandbox.open().remove("db").unwrap();
    sandbox.open().remove("server").unwrap();
    assert!(sandbox.text().contains("# team note"));
    assert_eq!(sandbox.open().sources().unwrap().sources.len(), 1);
}

#[test]
fn given_unusable_config_then_every_command_fails_without_overwrite() {
    let entry = "[[sources]]\nid = \"src:a\"\nalias = \"a\"\npath = \"a\"\n";
    let cases = [
        ("version = 2\n".to_owned(), "unsupported_version"),
        ("version = \"1\"\n".to_owned(), "invalid_config"),
        ("custom = true\n".to_owned(), "invalid_config"),
        ("version = 1\ncustom = true\n".to_owned(), "invalid_config"),
        ("version = 1\n[[sour".to_owned(), "invalid_config"),
        (String::new(), "invalid_config"),
        (format!("version = 1\n{entry}{entry}"), "invalid_config"),
        (format!("version = 1\n{entry}extra = 1\n"), "invalid_config"),
        (
            format!("version = 1\n{}", entry.replace("src:a", "local")),
            "invalid_config",
        ),
        (
            format!("version = 1\n{}", entry.replace("\"a\"", "\"a b\"")),
            "invalid_config",
        ),
    ];
    let sandbox = Sandbox::new();
    for (text, code) in cases {
        fs::write(sandbox.config(), &text).unwrap();
        let workspace = sandbox.open();
        let errors = [
            workspace.sources().unwrap_err(),
            workspace.doctor().unwrap_err(),
            workspace
                .add(&sandbox.path("server"), "server", &mut granted)
                .unwrap_err(),
            workspace.remove("a").unwrap_err(),
            workspace.bind(LOCAL, "a").unwrap_err(),
        ];
        for error in errors {
            assert_eq!(error.code, code, "{text}: {}", error.message);
        }
        assert_eq!(sandbox.text(), text);
    }
}

#[test]
fn given_binding_uses_an_alias_then_stop_instead_of_missing_dependencies() {
    let sandbox = Sandbox::new();
    let server = sandbox.add("server", "server");
    let db = sandbox.add("database", "db");
    let original = sandbox.text();
    for (source, database, wrong) in [
        (server.as_str(), "db", "\"db\""),
        ("server", db.as_str(), "\"server\""),
        ("--json", db.as_str(), "\"--json\""),
    ] {
        let text =
            format!("{original}[[bindings]]\nsource = \"{source}\"\ndatabase = \"{database}\"\n");
        fs::write(sandbox.config(), &text).unwrap();
        let workspace = sandbox.open();
        for error in [
            workspace.doctor().unwrap_err(),
            workspace.sources().unwrap_err(),
            workspace.bind("server", "db").unwrap_err(),
        ] {
            assert_eq!(error.code, "invalid_config");
            assert!(error.message.contains(wrong), "{}", error.message);
            assert!(error.message.contains("nex bind"), "{}", error.message);
        }
        assert_eq!(sandbox.text(), text);
    }
}

#[test]
fn given_comment_beside_a_value_when_it_changes_then_keep_the_comment() {
    let sandbox = Sandbox::new();
    sandbox.add("server", "server");
    let text = sandbox.text();
    let line = text.lines().find(|l| l.starts_with("path = ")).unwrap();
    fs::write(
        sandbox.config(),
        text.replace(line, &format!("{line} # owner: team A")),
    )
    .unwrap();
    fs::rename(sandbox.path("server"), sandbox.path("moved")).unwrap();
    sandbox
        .open()
        .relocate("server", &sandbox.path("moved"), &mut granted)
        .unwrap();
    let text = sandbox.text();
    let line = text.lines().find(|l| l.starts_with("path = ")).unwrap();
    assert!(line.contains("moved") && line.ends_with(" # owner: team A"));
}

#[test]
fn given_no_workspace_then_ask_for_init_without_creating_it() {
    let sandbox = Sandbox::new();
    fs::create_dir(sandbox.path("server/.git")).unwrap();
    let error = Workspace::open(&sandbox.path("server"))
        .and_then(|w| w.sources())
        .unwrap_err();
    assert_eq!(error.code, "not_initialized");
    assert!(error.message.contains("nex init"));
    assert!(!sandbox.path("server/.nex").exists());
}

#[test]
fn given_healthy_workspace_then_doctor_reports_nothing_and_writes_nothing() {
    let sandbox = Sandbox::new();
    sandbox.add("server", "server");
    let before = sandbox.text();
    let entries = || {
        fs::read_dir(sandbox.path("client/.nex"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<Vec<_>>()
    };
    let files = entries();
    assert!(sandbox.open().doctor().unwrap().issues.is_empty());
    assert_eq!(sandbox.text(), before);
    assert_eq!(entries(), files);
}

#[test]
fn given_broken_settings_then_doctor_suggests_commands_that_fix_them() {
    let sandbox = Sandbox::new();
    let server = sandbox.add("server", "server");
    let db = sandbox.add("database", "db");
    sandbox.add("database2", "db2");
    fs::rename(sandbox.path("database2"), sandbox.path("moved")).unwrap();
    let text = sandbox.text()
        + "[[sources]]\nid = \"src:copy\"\nalias = \"copy\"\npath = \"../server\"\n"
        + &format!("[[bindings]]\nsource = \"{server}\"\ndatabase = \"src:gone\"\n")
        + &format!("[[bindings]]\nsource = \"src:lost\"\ndatabase = \"{db}\"\n")
        + &format!("[[bindings]]\nsource = \"{db}\"\ndatabase = \"{db}\"\n");
    fs::write(sandbox.config(), &text).unwrap();

    let issues = sandbox.open().doctor().unwrap().issues;
    let found: Vec<_> = issues
        .iter()
        .map(|i| (i.code, i.source.as_str(), i.fix.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("missing_path", "db2", "nex relocate db2 <new-path>"),
            ("duplicate_path", "copy", "nex remove copy"),
            ("broken_binding", "server", "nex bind server <database>"),
            ("broken_binding", "src:lost", "nex remove src:lost"),
            ("broken_binding", "db", "nex bind db <database>"),
        ]
    );
    assert_eq!(sandbox.text(), text);

    let workspace = sandbox.open();
    workspace
        .relocate("db2", &sandbox.path("moved"), &mut granted)
        .unwrap();
    workspace.remove("copy").unwrap();
    workspace.bind("server", "db").unwrap();
    let removed = workspace.remove("src:lost").unwrap();
    assert!(removed.source.is_none());
    assert_eq!(removed.removed_bindings.len(), 1);
    workspace.bind("db", "db2").unwrap();
    assert!(workspace.doctor().unwrap().issues.is_empty());
}

#[cfg(unix)]
#[test]
fn given_approved_path_now_links_elsewhere_then_doctor_asks_to_confirm_it() {
    let sandbox = Sandbox::new();
    sandbox.add("server", "server");
    fs::rename(sandbox.path("server"), sandbox.path("old")).unwrap();
    std::os::unix::fs::symlink(sandbox.path("database"), sandbox.path("server")).unwrap();
    let workspace = sandbox.open();
    assert_eq!(
        workspace.doctor().unwrap().issues[0].code,
        "redirected_path"
    );
    let error = workspace
        .relocate("server", &sandbox.path("server"), &mut |_| Approval::Denied)
        .unwrap_err();
    assert_eq!(error.code, "approval_denied");
    workspace
        .relocate("server", &sandbox.path("server"), &mut granted)
        .unwrap();
    assert!(workspace.doctor().unwrap().issues.is_empty());
}

#[test]
fn given_concurrent_changes_then_all_are_kept() {
    let sandbox = Sandbox::new();
    sandbox.add("database", "db");
    for id in 0..8 {
        fs::create_dir(sandbox.path(&format!("repo{id}"))).unwrap();
    }
    let gate = std::sync::Barrier::new(16);
    thread::scope(|scope| {
        for id in 0..8 {
            let (sandbox, gate) = (&sandbox, &gate);
            scope.spawn(move || {
                gate.wait();
                let alias = format!("repo{id}");
                sandbox.add(&alias, &alias);
                sandbox.open().bind(&alias, "db").unwrap();
            });
            // The same folder under competing aliases: exactly one may win.
            scope.spawn(move || {
                gate.wait();
                let path = sandbox.path("server");
                let _ = sandbox.open().add(&path, &format!("s{id}"), &mut granted);
            });
        }
    });
    let list = sandbox.open().sources().unwrap().sources;
    assert_eq!(list.len(), 1 + 1 + 8 + 1);
    assert_eq!(list.iter().filter(|s| s.database.is_some()).count(), 8);
    assert!(sandbox.open().doctor().unwrap().issues.is_empty());
}

#[test]
fn given_wrong_sql_calls_then_tell_what_is_wrong() {
    let sandbox = Sandbox::new();
    let error = |entry: &str| {
        let text = format!("version = 1\n[[sql_calls]]\n{entry}\n");
        fs::write(sandbox.config(), text).unwrap();
        let error = sandbox.open().sources().unwrap_err();
        assert_eq!(error.code, "invalid_config", "{entry}");
        error.message
    };
    let rest = "methods = [\"RunSql\"]\nsql_argument = 0";
    for (entry, reason) in [
        (format!("type = \"\"\n{rest}"), "is not the name of a class"),
        (
            format!("type = \"Shop..Db\"\n{rest}"),
            "is not the name of a class",
        ),
        (
            format!("type = \"Db<int>\"\n{rest}"),
            "without type arguments",
        ),
        (rest.to_owned(), "missing field `type`"),
        (
            "type = \"Db\"\nmethods = []\nsql_argument = 0".into(),
            "methods of Db in [[sql_calls]] is empty",
        ),
        (
            "type = \"Db\"\nmethods = [\"Run()\"]\nsql_argument = 0".into(),
            "method \"Run()\" of Db",
        ),
        (
            "type = \"Db\"\nmethods = [\"Run\"]".into(),
            "missing field `sql_argument`",
        ),
        (
            "type = \"Db\"\nmethods = [\"Run\"]\nsql_argument = -1".into(),
            "sql_argument",
        ),
        (format!("type = \"Db\"\n{rest}\nextra = 1"), "extra"),
    ] {
        let message = error(&entry);
        assert!(message.contains(reason), "{entry}: {message}");
    }
    let good = "version = 1\n[[sql_calls]]\ntype = \"Shop.Data.Db_1\"\nmethods = [\"RunSql\", \"Load\"]\nsql_argument = 1\n";
    fs::write(sandbox.config(), good).unwrap();
    sandbox.add("server", "server");
    assert!(sandbox.text().contains(&good["version = 1\n".len()..]));
}
