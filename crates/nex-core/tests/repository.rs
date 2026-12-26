//! What Git says about sources, also when their repositories are unusual or hostile.

use nex_core::repository::Revision;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = env::temp_dir().join(format!("nex-git-{}-{id}", process::id()));
        fs::create_dir(&folder).unwrap();
        Self(folder.canonicalize().map(|p| nex_core::plain(&p)).unwrap())
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(&self, folder: &str, args: &[&str]) -> String {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=demo",
                "-c",
                "user.email=demo@example.invalid",
            ])
            .args([
                "-c",
                "protocol.file.allow=always",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(self.0.join(folder))
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {error}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// A repository with `src/a.sql` and `other/b.sql`. Returns its commit.
    fn repository(&self, name: &str) -> String {
        self.write(&format!("{name}/src/a.sql"), "a\n");
        self.write(&format!("{name}/other/b.sql"), "b\n");
        self.git(name, &["init", "--quiet"]);
        self.commit(name)
    }

    fn commit(&self, name: &str) -> String {
        self.git(name, &["add", "--all"]);
        self.git(name, &["commit", "--quiet", "--message", "test"]);
        self.git(name, &["rev-parse", "HEAD"])
    }

    fn of(&self, path: &str) -> Revision {
        Revision::of(&self.0.join(path))
    }
}

fn changed(revision: &Revision) -> Vec<&str> {
    assert_eq!((revision.repository, revision.reason), ("git", None));
    revision
        .uncommitted
        .as_ref()
        .unwrap()
        .iter()
        .map(String::as_str)
        .collect()
}

const NONE: [&str; 0] = [];

#[test]
fn a_folder_without_git_has_no_version() {
    let folder = Folder::new();
    folder.write("plain/a.sql", "a");
    let revision = folder.of("plain");
    assert_eq!((revision.repository, revision.reason), ("none", None));
    assert!(revision.commit.is_none() && revision.uncommitted.is_none());
    // Something that only looks like a repository.
    folder.write("plain/.git", "gitdir: nowhere\n");
    let revision = folder.of("plain");
    assert_eq!(revision.repository, "unknown");
    assert!(revision.reason.is_some());
}

#[test]
fn commits_and_uncommitted_files_are_told_for_the_folder_of_the_source() {
    let folder = Folder::new();
    folder.write("new/a.sql", "a");
    folder.git("new", &["init", "--quiet"]);
    let revision = folder.of("new");
    assert_eq!(revision.commit, None, "no commit yet");
    assert_eq!(changed(&revision), ["a.sql"]);

    let commit = folder.repository("main");
    let revision = folder.of("main");
    assert_eq!(revision.commit.as_ref(), Some(&commit));
    assert_eq!(changed(&revision), NONE);
    // Changed, untracked, staged, deleted, with an unusual name, and data of nex.
    folder.write("main/src/a.sql", "changed\n");
    folder.write("main/src/new folder/é.sql", "new\n");
    folder.write("main/src/.nex/config.toml", "version = 1\n");
    folder.write("main/src/staged.sql", "staged\n");
    folder.git("main", &["add", "src/staged.sql"]);
    fs::remove_file(folder.0.join("main/other/b.sql")).unwrap();
    assert_eq!(
        changed(&folder.of("main")),
        [
            "other/b.sql",
            "src/a.sql",
            "src/new folder/",
            "src/staged.sql"
        ]
    );
    assert_eq!(
        changed(&folder.of("main/src")),
        ["a.sql", "new folder/", "staged.sql"]
    );
    assert_eq!(changed(&folder.of("main/other")), ["b.sql"]);

    // Nothing of the source itself is known to Git, here also in a folder of its own.
    folder.write("main/lib/sql/c.sql", "c\n");
    assert_eq!(changed(&folder.of("main/lib")), ["."]);
    assert_eq!(changed(&folder.of("main/lib/sql")), ["."]);

    // A detached worktree, where `.git` is a file.
    folder.git(
        "main",
        &["worktree", "add", "--quiet", "--detach", "../tree"],
    );
    assert!(folder.0.join("tree/.git").is_file());
    let revision = folder.of("tree/src");
    assert_eq!(revision.commit, Some(commit));
    assert_eq!(changed(&revision), NONE);
}

#[test]
fn a_merge_conflict_is_an_uncommitted_file() {
    let folder = Folder::new();
    folder.repository("main");
    folder.git("main", &["checkout", "--quiet", "-b", "side"]);
    folder.write("main/src/a.sql", "side\n");
    folder.commit("main");
    folder.git("main", &["checkout", "--quiet", "-"]);
    folder.write("main/src/a.sql", "main\n");
    folder.commit("main");
    // Without a name Git stops before there is a conflict.
    let merge = Command::new("git")
        .args(["-c", "user.name=demo"])
        .args(["-c", "user.email=demo@example.invalid"])
        .args(["merge", "side"])
        .current_dir(folder.0.join("main"))
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&merge.stdout);
    assert!(output.contains("CONFLICT"), "{output}");
    assert_eq!(changed(&folder.of("main")), ["src/a.sql"]);
}

#[test]
fn changes_in_submodules_are_visible() {
    let folder = Folder::new();
    folder.repository("library");
    folder.repository("main");
    folder.git(
        "main",
        &["submodule", "--quiet", "add", "../library", "libs/library"],
    );
    folder.commit("main");
    assert_eq!(changed(&folder.of("main")), NONE);
    folder.write("main/libs/library/src/a.sql", "changed\n");
    assert_eq!(changed(&folder.of("main")), ["libs/library/src/a.sql"]);
    // Not checked out: an empty folder.
    folder.git(
        "main",
        &["submodule", "--quiet", "deinit", "--force", "--all"],
    );
    assert_eq!(changed(&folder.of("main")), NONE);
}

/// Every setting here would start a program that leaves a mark.
#[test]
fn a_repository_cannot_make_nex_run_programs_or_change_it() {
    let folder = Folder::new();
    folder.repository("library");
    folder.repository("main");
    folder.write("main/.gitattributes", "*.sql filter=evil diff=evil\n");
    folder.git(
        "main",
        &["submodule", "--quiet", "add", "../library", "library"],
    );
    folder.commit("main");
    let mark = folder.0.join("mark");
    let shown = mark.to_str().unwrap().replace('\\', "/");
    let run = format!("sh -c 'echo ran >>\"{shown}\"; cat'");
    for repository in ["main", "main/library"] {
        for key in [
            "core.fsmonitor",
            "filter.evil.clean",
            "filter.evil.smudge",
            "filter.evil.process",
            "diff.evil.command",
            "diff.evil.textconv",
            "diff.external",
            "core.pager",
        ] {
            folder.git(repository, &["config", key, &run]);
        }
        folder.git(repository, &["config", "filter.evil.required", "true"]);
    }
    let hooks = folder.0.join("main/.git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    for hook in ["post-index-change", "fsmonitor-watchman", "pre-commit"] {
        let path = hooks.join(hook);
        fs::write(&path, format!("#!/bin/sh\necho ran >>\"{shown}\"\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    // Same size, so only the content, and with it the filter, could tell the difference.
    folder.write("main/src/a.sql", "x\n");
    folder.write("main/library/src/a.sql", "x\n");
    folder.write("main/other/b.sql", "b\n");
    let _ = fs::remove_file(&mark);
    let index = fs::read(folder.0.join("main/.git/index")).unwrap();
    let revision = folder.of("main");
    assert_eq!(changed(&revision), ["library/src/a.sql", "src/a.sql"]);
    assert!(!mark.exists(), "{:?}", fs::read_to_string(&mark));
    assert_eq!(fs::read(folder.0.join("main/.git/index")).unwrap(), index);
    assert!(!Path::new(&folder.0.join("main/.git/index.lock")).exists());
}
