//! What `nex impact` reports for changes, and what it leaves unconfirmed.

mod common;

use common::Sandbox;
use nex_core::impact::{impact, published_impact, ImpactReport, Kind};
use std::fs;

fn compare(sandbox: &Sandbox) -> ImpactReport {
    let before = fs::read(sandbox.root().join(".nex/index.db")).unwrap();
    let report = impact(&sandbox.open(), &sandbox.registry(), None, usize::MAX).unwrap();
    let after = fs::read(sandbox.root().join(".nex/index.db")).unwrap();
    assert!(before == after, "impact changed the index");
    report
}

/// `<change>[/reason] <name>: <distance> <graph> <dependent>, ...`
fn changes(report: &ImpactReport) -> Vec<String> {
    let all = report.users();
    let one = |c: &nex_core::impact::Change| {
        let reason = c.reason.iter().map(|r| format!("/{r}")).collect::<String>();
        let users = all.of(c).into_iter();
        let users = users.map(|u| format!("{} {:?} {}", u.distance(), u.graph(), u.dependent.name));
        let users = users.collect::<Vec<_>>().join(", ");
        format!("{:?}{reason} {}: {users}", c.change, c.name)
    };
    report.changes.iter().map(one).collect()
}

/// `<source> <file> <code>`
fn notes(report: &ImpactReport) -> Vec<String> {
    let text = |t: &Option<String>| t.clone().unwrap_or_else(|| "-".into());
    let all = report.unconfirmed.iter();
    all.map(|n| format!("{} {} {}", text(&n.source), text(&n.file), n.code))
        .collect()
}

const NOTHING: [&str; 0] = [];

#[test]
fn deleted_new_and_changed_procedures_use_the_right_graph() {
    let sandbox = Sandbox::shop("graphs");
    sandbox.scan();
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(notes(&report), NOTHING);
    assert!(report.complete);

    // Close is gone, but its caller still runs it. New has a caller only now. Save lost one
    // caller, got another one and kept the third.
    sandbox.write(
        "db/other.sql",
        "proc Keeps\nuses Save\nend\nproc Loses\nuses Save\n",
    );
    sandbox.scan();
    sandbox.delete("db/close.sql");
    sandbox.write("db/save.sql", "proc Save\nuses Audit\n");
    sandbox.write("db/new.sql", "proc New\nuses Orders\n");
    sandbox.write(
        "db/other.sql",
        "proc Keeps\nuses Save\nend\nproc Loses\nuses New\nend\nproc Gets\nuses Save\n",
    );
    let report = compare(&sandbox);
    assert_eq!(
        changes(&report),
        [
            "Deleted db::dbo.close: 1 Old server::Close, 2 Old local::Cancel",
            "Modified/content db::dbo.loses: ",
            "Modified/content db::dbo.save: 1 New db::dbo.gets, 1 Both db::dbo.keeps, \
             1 Old db::dbo.loses, 1 Both server::Save, 2 Both local::Submit",
            "Added db::dbo.gets: ",
            "Added db::dbo.new: 1 New db::dbo.loses",
        ]
    );
    // The evidence says where to look, in both versions.
    let users = report.users().of(&report.changes[2]);
    let keeps = users.iter().find(|u| u.dependent.name.ends_with("keeps"));
    let keeps = keeps.unwrap().dependent;
    let place = |e: &Option<nex_core::impact::Evidence>| {
        let place = &e.as_ref().unwrap().places[0];
        (place.file.clone(), place.line)
    };
    assert_eq!(place(&keeps.old), ("other.sql".into(), 2));
    assert_eq!(place(&keeps.new), ("other.sql".into(), 2));

    let near = impact(&sandbox.open(), &sandbox.registry(), None, 1).unwrap();
    assert_eq!(
        changes(&near)[0],
        "Deleted db::dbo.close: 1 Old server::Close"
    );
}

#[test]
fn an_earlier_snapshot_can_be_the_base_after_a_scan() {
    let sandbox = Sandbox::shop("base");
    let first = sandbox.scan().snapshot;
    // Scans without a change keep the first ID usable.
    sandbox.scan();
    let second = sandbox.scan().snapshot;
    sandbox.delete("db/close.sql");
    let third = sandbox.scan().snapshot;
    let registry = sandbox.registry();
    let compare = |base| impact(&sandbox.open(), &registry, base, usize::MAX);
    assert_eq!(changes(&compare(None).unwrap()), NOTHING);
    assert_eq!(changes(&compare(Some(third)).unwrap()), NOTHING);
    for base in first..=second {
        let report = compare(Some(base)).unwrap();
        assert_eq!(changes(&report).len(), 1);
        assert_eq!((report.base.id, report.other_bases[0].id), (second, third));
    }
    let error = compare(Some(third + 1)).unwrap_err();
    assert_eq!(error.code, "unknown_snapshot");
    assert!(error.message.contains("use one of 3, 4"), "{error}");
    let new = Sandbox::shop("unscanned");
    let error = impact(&new.open(), &registry, None, 1).unwrap_err();
    assert_eq!(error.code, "not_scanned");
}

#[test]
fn concurrent_publications_keep_the_previous_snapshot_paired_with_the_latest() {
    let sandbox = Sandbox::shop("published");
    sandbox.scan();
    let workspace = sandbox.open();
    let registry = sandbox.registry();
    let check = || {
        let (status, report) = published_impact(&workspace, &registry, None, 1).unwrap();
        let latest = status.snapshot.unwrap().id;
        assert_eq!(status.snapshots.last().unwrap().id, latest);
        assert_eq!(report.base.id, (latest - 1).max(1));
    };
    check();

    // Make every publication distinct and retain the entire history throughout
    // the test, so that an in-flight read never loses its chosen snapshots.
    let root = sandbox.root();
    let writer = std::thread::spawn(move || {
        let snapshot = nex_store::snapshot(&root, None).unwrap().unwrap();
        let mut version = snapshot.version.unwrap();
        for n in 2..=nex_store::KEPT {
            version.fingerprint = format!("revision-{n}");
            let publication = nex_store::Publication {
                graph: &snapshot.graph,
                version: Some(&version),
                reused: &[],
                analyses: &[],
            };
            nex_store::publish_version(&root, &publication, || false)
                .unwrap()
                .unwrap();
        }
    });
    while !writer.is_finished() {
        check();
    }
    writer.join().unwrap();
    check();
}

#[test]
fn an_offline_source_is_not_deleted_and_the_others_are_compared() {
    for case in ["missing", "empty", "file"] {
        let sandbox = Sandbox::shop(case);
        sandbox.scan();
        sandbox.rename("server", "away");
        let folder = sandbox.folder.join("server");
        let code = match case {
            "missing" => "offline",
            "empty" => {
                fs::create_dir(folder).unwrap();
                "empty_source"
            }
            _ => {
                fs::write(folder, "").unwrap();
                "offline"
            }
        };
        sandbox.delete("db/close.sql");
        sandbox.write("app/main.code", "fn Submit\ncall Shop/Save\nend\n");
        let report = compare(&sandbox);
        // Code of the server may explain that of the app, so Cancel is not certain.
        assert_eq!(
            changes(&report),
            [
                "Deleted db::dbo.close: 1 Old server::Close, 2 Old local::Cancel",
                "Unconfirmed/missing_source local::Cancel: ",
            ],
            "{case}"
        );
        assert_eq!(notes(&report), [format!("server - {code}")], "{case}");
        let server = &report.sources[1];
        assert!(!server.compared && server.files.is_empty());
        let json = serde_json::to_string(&report).unwrap();
        let folder = sandbox.folder.file_name().unwrap().to_str().unwrap();
        assert!(!json.contains(folder), "an absolute path is shown: {json}");

        // It comes back unchanged.
        let _ = fs::remove_dir(sandbox.folder.join("server"));
        let _ = fs::remove_file(sandbox.folder.join("server"));
        sandbox.rename("away", "server");
        assert_eq!(compare(&sandbox).sources[1].files, []);
    }
}

#[test]
fn files_that_cannot_be_analyzed_leave_their_objects_unconfirmed() {
    let sandbox = Sandbox::shop("files");
    sandbox.scan();
    let close = "Unconfirmed/{} db::dbo.close: 1 Old server::Close, 2 Old local::Cancel";
    for (content, code) in [
        (&[0xFF, 0xFE, 0x00][..], "unsupported_encoding"),
        (b"???", "parse_error"),
    ] {
        sandbox.write("db/close.sql", content);
        let report = compare(&sandbox);
        assert_eq!(changes(&report), [close.replace("{}", code)]);
        assert_eq!(notes(&report)[0], format!("db close.sql {code}"));
    }
    // The procedure may have moved into the file with the error.
    sandbox.delete("db/close.sql");
    sandbox.write("db/moved.sql", "???");
    let report = compare(&sandbox);
    assert_eq!(changes(&report), [close.replace("{}", "incomplete")]);
    // An error that was there before says nothing about it.
    sandbox.write("db/close.sql", "proc Close\nuses Orders\n");
    sandbox.scan();
    sandbox.delete("db/close.sql");
    assert!(changes(&compare(&sandbox))[0].starts_with("Deleted db::dbo.close"));
}

#[cfg(unix)]
#[test]
fn a_folder_that_became_a_broken_link_hides_its_files() {
    let sandbox = Sandbox::shop("link");
    sandbox.write("db/procs/new.sql", "proc New\n");
    sandbox.scan();
    fs::remove_dir_all(sandbox.folder.join("db/procs")).unwrap();
    assert_eq!(changes(&compare(&sandbox)), ["Deleted db::dbo.new: "]);
    // The name of a link alone does not say that it is a folder, so give it an extension.
    sandbox.rename("db/save.sql", "db/x.sql/save.sql");
    sandbox.scan();
    fs::remove_dir_all(sandbox.folder.join("db/x.sql")).unwrap();
    std::os::unix::fs::symlink("nowhere", sandbox.folder.join("db/x.sql")).unwrap();
    let report = compare(&sandbox);
    assert!(changes(&report)[0].starts_with("Unconfirmed/unreadable db::dbo.save"));
}

#[test]
fn without_an_analyzer_only_changed_files_are_uncertain() {
    let mut sandbox = Sandbox::shop("unavailable");
    sandbox.scan();
    sandbox.sql = None;
    sandbox.code = None;
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(notes(&report), ["- - no_analyzer"; 2]);
    assert!(report.sources.iter().all(|s| s.files.is_empty()));
    sandbox.write("db/save.sql", "proc Save\n");
    let report = compare(&sandbox);
    assert_eq!(
        changes(&report),
        ["Unconfirmed/no_analyzer db::dbo.save: 1 Old server::Save, 2 Old local::Submit"]
    );

    // The other way round, nothing is new only because it is analyzed now.
    sandbox.write("db/save.sql", "proc Save\nuses Orders\n");
    sandbox.scan();
    (sandbox.sql, sandbox.code) = (Some("1"), Some("1"));
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(notes(&report), ["- - not_analyzed_before"; 2]);
    sandbox.write("db/new.sql", "proc New\n");
    assert_eq!(changes(&compare(&sandbox)), ["Added db::dbo.new: "]);
}

#[test]
fn a_language_that_is_new_to_nex_is_no_change_of_its_files() {
    let sandbox = Sandbox::shop("upgrade");
    nex_core::scan::scan(&sandbox.open(), &sandbox.older()).unwrap();
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(notes(&report), ["- - not_analyzed_before"]);
    assert!(report.sources.iter().all(|s| s.files.is_empty()));
    // What the snapshot knows is compared as before.
    sandbox.write("db/new.sql", "proc New\n");
    assert_eq!(changes(&compare(&sandbox)), ["Added db::dbo.new: "]);
}

#[test]
fn only_real_changes_of_an_object_count() {
    let mut sandbox = Sandbox::shop("text");
    sandbox.scan();
    // Comments, empty lines, line ends, and another place.
    sandbox.write("db/save.sql", "# new\r\n\r\nproc Save\r\n  uses Orders\r\n");
    sandbox.rename("db/close.sql", "db/procs/close.sql");
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(report.sources[2].files.len(), 3);

    // Something else in the file may concern all of its objects.
    sandbox.write(
        "db/tables.sql",
        "option x\ntable Orders\nend\ntable Audit\nend\n",
    );
    let report = compare(&sandbox);
    let shown = changes(&report);
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0], "Modified/surroundings db::dbo.audit: ");
    assert!(shown[1].starts_with("Modified/surroundings db::dbo.orders: 1 Both"));
    assert_eq!(notes(&report), ["db tables.sql untraced"]);

    // A new analyzer alone is no change of the code.
    sandbox.scan();
    (sandbox.sql, sandbox.code) = (Some("2"), Some("2"));
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(notes(&report), ["- - analyzer_changed"; 2]);
}

#[test]
fn a_changed_library_and_package_are_changes() {
    let sandbox = Sandbox::shop("library");
    sandbox.scan();
    sandbox.write("server/lib.bin", "two");
    assert_eq!(
        changes(&compare(&sandbox)),
        ["Modified/content server::lib.bin: "]
    );
    sandbox.delete("server/lib.bin");
    assert_eq!(changes(&compare(&sandbox)), ["Deleted server::lib.bin: "]);
    sandbox.write("server/lib.bin", "one");
    // The same functions belong to another package, and the callers still use the old one.
    sandbox.write("server/shop.project", "Store");
    assert_eq!(
        changes(&compare(&sandbox)),
        [
            "Deleted/identity server::Close: 1 Old local::Cancel",
            "Deleted/identity server::Save: 1 Old local::Submit",
            "Added server::Close: ",
            "Added server::Save: ",
        ]
    );
}

#[test]
fn another_database_in_a_source_does_not_replace_its_objects() {
    let sandbox = Sandbox::shop("databases");
    sandbox.write(
        "db/tables.sql",
        "use Main\ntable Orders\nend\ntable Audit\nend\n",
    );
    sandbox.delete("db/save.sql");
    sandbox.delete("db/close.sql");
    sandbox.scan();
    // Now nex needs the name of the database to tell the tables apart.
    sandbox.write("db/log.sql", "use Archive\ntable Log\n");
    let report = compare(&sandbox);
    assert_eq!(changes(&report), ["Added db::dbo.log in archive: "]);
}

#[test]
fn changed_settings_are_no_deletion() {
    let sandbox = Sandbox::shop("settings");
    sandbox.write("db2/save.sql", "proc Save\n");
    sandbox.add("db2", "db2");
    sandbox.scan();
    sandbox.open().bind("server", "db2").unwrap();
    let report = compare(&sandbox);
    // The code is the same, but it runs another procedure now.
    assert_eq!(
        changes(&report),
        [
            "Modified/relations server::Close: 1 Both local::Cancel",
            "Modified/relations server::Save: 1 Both local::Submit",
        ]
    );
    assert_eq!(notes(&report), ["server - binding_changed"]);
    sandbox.open().bind("server", "db").unwrap();

    sandbox.open().remove("db2").unwrap();
    sandbox.write("more/more.sql", "proc More\n");
    sandbox.add("more", "more");
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(
        notes(&report),
        ["db2 - removed_source", "more - new_source"]
    );

    // The ID stays when the folder moves.
    sandbox.scan();
    sandbox.rename("server", "moved");
    let mut allow = |_: &std::path::Path| nex_core::workspace::Approval::Granted;
    let to = sandbox.folder.join("moved");
    sandbox.open().relocate("server", &to, &mut allow).unwrap();
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(notes(&report), NOTHING);
}

#[test]
fn a_deleted_file_with_an_error_elsewhere_in_code_stays_uncertain() {
    let sandbox = Sandbox::shop("shared");
    sandbox.write("server/more.code", "fn More\ncall Save\n");
    sandbox.scan();
    sandbox.write("server/orders.code", "fn Save\nsql Save\nend\n");
    sandbox.write("server/more.code", "???");
    let report = compare(&sandbox);
    assert_eq!(
        changes(&report),
        [
            "Unconfirmed/incomplete server::Close: 1 Old local::Cancel",
            "Unconfirmed/parse_error server::More: ",
        ]
    );
    assert!(report.changes.iter().all(|c| c.change == Kind::Unconfirmed));
}

/// Code that is turned off says nothing about the rest of its file, or about other files.
#[test]
fn code_that_is_turned_off_does_not_hide_changes_elsewhere() {
    let expected = "Modified/relations server::Save: 1 Both local::Submit";
    let code = "fn Save\nsql $Name\nend\nfn Close\nsql Close\nend\n";
    for off in ["", "off\nfn Debug\nend\non\n"] {
        let sandbox = Sandbox::shop("off");
        sandbox.write("server/orders.code", format!("{off}{code}"));
        sandbox.write("server/names.code", "let Name Save\n");
        sandbox.write("server/log.code", format!("{off}fn Log\nend\n"));
        sandbox.write("db2/save.sql", "proc Save\nend\nproc Close\n");
        sandbox.add("db2", "db2");
        sandbox.scan();
        assert!(compare(&sandbox).complete);

        sandbox.write("server/names.code", "let Name Close\n");
        let report = compare(&sandbox);
        assert_eq!(changes(&report), [expected], "{off}");
        assert_eq!(notes(&report), ["server names.code untraced"]);
        assert!(!report.complete);

        // Another file with such code changes at the same time.
        let log = format!("{off}fn Log\ncall Save\nend\n");
        sandbox.write("server/log.code", log);
        let report = compare(&sandbox);
        let expected = [
            "Modified/content server::Log: ",
            "Modified/relations server::Save: 1 Both local::Submit, 1 New server::Log",
        ];
        assert_eq!(changes(&report), expected, "{off}");

        sandbox.write("server/names.code", "let Name Save\n");
        sandbox.open().bind("server", "db2").unwrap();
        let expected = [
            "Modified/relations server::Close: 1 Both local::Cancel",
            "Modified/content server::Log: ",
            "Modified/relations server::Save: 1 Both local::Submit, 1 New server::Log",
        ];
        assert_eq!(changes(&compare(&sandbox)), expected, "{off}");
        sandbox.open().bind("server", "db").unwrap();

        // The same functions in another package.
        sandbox.write("server/shop.project", "Store");
        let shown = changes(&compare(&sandbox));
        let has = |start: &str| shown.iter().any(|line| line.starts_with(start));
        assert!(has("Deleted/identity server::Close: 1 Old local::Cancel"));
        assert!(has("Added server::Close: "), "{shown:?}");
    }
}

#[test]
fn a_function_that_is_turned_off_is_not_certainly_deleted() {
    let sandbox = Sandbox::shop("turned-off");
    sandbox.scan();
    let save = "fn Save\nsql Save\nend\n";
    let close = "fn Close\nsql Close\nend\n";
    let same = format!("{save}off\n{close}on\n");
    sandbox.write("server/orders.code", &same);
    let report = compare(&sandbox);
    let gone = "Unconfirmed/{} server::Close: 1 Old local::Cancel";
    let of = |report: &ImpactReport, reason: &str| {
        let line = gone.replace("{}", reason);
        assert!(changes(report).contains(&line), "{:?}", changes(report));
        let deleted = report.changes.iter().any(|c| c.change == Kind::Deleted);
        assert!(!deleted && !report.complete);
    };
    of(&report, "conditional_code");
    assert_eq!(notes(&report)[0], "server orders.code conditional_code");
    // Or into another file.
    sandbox.write("server/orders.code", save);
    sandbox.write("server/more.code", format!("off\n{close}on\n"));
    of(&compare(&sandbox), "incomplete");

    // It is back, and this is certain.
    sandbox.delete("server/more.code");
    sandbox.write("server/orders.code", &same);
    sandbox.scan();
    sandbox.write("server/orders.code", format!("{save}{close}"));
    assert!(
        changes(&compare(&sandbox)).contains(&"Added server::Close: 1 New local::Cancel".into())
    );
}

/// Then anything can be the reason for what differs. It must not go unnoticed either way.
#[test]
fn differences_that_a_broken_file_can_explain_are_unconfirmed() {
    let sandbox = Sandbox::shop("explained");
    let code = "fn Save\nsql $Name\nend\nfn Close\nsql Close\nend\n";
    sandbox.write("server/orders.code", code);
    sandbox.write("server/names.code", "let Name Save\n");
    sandbox.scan();
    sandbox.write("app/log.code", "???");
    sandbox.write("server/names.code", "let Name Close\n");
    let report = compare(&sandbox);
    let save = "Unconfirmed/incomplete server::Save: 1 Both local::Submit";
    assert_eq!(changes(&report), [save]);
    let broken = "local log.code parse_error";
    assert_eq!(notes(&report), [broken, "server names.code untraced"]);

    sandbox.write("server/names.code", "let Name Save\n");
    sandbox.write("server/shop.project", "Store");
    let report = compare(&sandbox);
    let expected = [
        "Unconfirmed/incomplete server::Close: 1 Old local::Cancel",
        "Unconfirmed/incomplete server::Close: ",
        "Unconfirmed/incomplete server::Save: 1 Old local::Submit",
        "Unconfirmed/incomplete server::Save: ",
    ];
    let mut shown = changes(&report);
    shown.sort_by_key(|line| (line.contains("Save"), !line.contains("Old")));
    assert_eq!(shown, expected);
    // Alone it changes nothing, but nobody can be sure of that.
    sandbox.write("server/shop.project", "Shop");
    let report = compare(&sandbox);
    assert_eq!(changes(&report), NOTHING);
    assert_eq!(notes(&report), [broken]);
    assert!(!report.complete);
}

/// A file that many use: its objects have the same callers, which are listed only once.
#[test]
fn changes_share_their_callers() {
    let sandbox = Sandbox::new("shared-callers");
    let count = 40;
    let table = |i: usize| format!("table T{i}\nuses T{}\nend\n", (i + 1) % count);
    let tables: String = (0..count).map(table).collect();
    sandbox.write("app/tables.sql", &tables);
    for i in 0..count {
        let text = format!("proc P{i}\nuses T{i}\nend\nproc Q{i}\nuses P{i}\n");
        sandbox.write(&format!("app/p{i}.sql"), text);
    }
    sandbox.scan();
    sandbox.write("app/tables.sql", format!("option x\n{tables}"));
    sandbox.write("app/p0.sql", "proc P0\nuses T1\nend\nproc Q0\nuses P0\n");
    let report = compare(&sandbox);
    assert_eq!(report.changes.len(), count + 1);
    // One for every relation of the two graphs, not for each of the changes.
    assert_eq!(report.dependents.len(), 3 * count + 1);
    assert!(report
        .dependents
        .iter()
        .all(|d| d.old.is_some() || d.new.is_some()));

    // Each change still has all of its own, with the distances and graphs of it. The tables
    // form a ring, so P0 still leads to T0 in the new graph, but on a longer way.
    let all = report.users();
    for change in &report.changes[1..] {
        let users = all.of(change);
        assert_eq!(users.len(), 3 * count, "{}", change.name);
    }
    let last = report.changes.iter().find(|c| c.name.ends_with(".t0"));
    let shown: Vec<_> = all
        .of(last.unwrap())
        .iter()
        .take(4)
        .map(|u| {
            assert!(!u.places().is_empty());
            format!("{} {:?} {}", u.distance(), u.graph(), u.dependent.name)
        })
        .collect();
    let expected = [
        "1 Old local::dbo.p0",
        "1 Both local::dbo.t39",
        "2 Both local::dbo.p39",
        "2 Both local::dbo.q0",
    ];
    assert_eq!(shown, expected);

    // With a limit, a relation can be near to one change and too far from another.
    let near = impact(&sandbox.open(), &sandbox.registry(), None, 1).unwrap();
    assert_eq!(near.depth, Some(1));
    let users = near.users();
    let of = |name: &str| {
        let change = near.changes.iter().find(|c| c.name.ends_with(name));
        let users = users.of(change.unwrap()).into_iter();
        users.map(|u| u.dependent.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(of(".t5"), ["local::dbo.p5", "local::dbo.t4"]);
    assert_eq!(of(".p0"), ["local::dbo.q0"]);
}

/// A part of a source becomes a source of its own. Its objects get another ID, but exist.
#[test]
fn a_new_source_inside_of_another_deletes_nothing() {
    use nex_core::status::status;
    let sandbox = Sandbox::shop("nested");
    sandbox.write("db/more/new.sql", "proc New\n");
    sandbox.write("db/more/old.sql", "option x\nproc Old\n");
    sandbox.write("db/users.sql", "proc User\nuses New\nuses Old\n");
    sandbox.scan();
    sandbox.add("db/more", "more");
    sandbox.delete("db/more/old.sql");
    let report = compare(&sandbox);
    assert_eq!(
        changes(&report),
        [
            "Deleted db::dbo.old: 1 Old db::dbo.user",
            "Unconfirmed/moved_source db::dbo.new: 1 Old db::dbo.user",
        ]
    );
    let detail = report.changes[1].detail.as_deref();
    assert_eq!(detail, Some("more/new.sql belongs to the source more now"));
    assert_eq!(
        notes(&report),
        ["db more/old.sql untraced", "more - new_source"]
    );
    let files = |changes: &[nex_core::impact::SourceImpact]| changes[2].files.len();
    assert_eq!(files(&report.sources), 1);
    let now = status(&sandbox.open(), &sandbox.registry()).unwrap();
    let changed: Vec<_> = now.sources[2].changes.iter().map(|c| &*c.file).collect();
    assert_eq!(changed, ["more/old.sql"]);

    // The published comparison must still distinguish an actual deletion from
    // a file that could have been reassigned to the new nested source.
    sandbox.scan();
    let (_, published) =
        published_impact(&sandbox.open(), &sandbox.registry(), None, usize::MAX).unwrap();
    assert_eq!(changes(&published), changes(&report));
    assert_eq!(published.sources[2].files, report.sources[2].files);
}
