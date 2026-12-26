//! What Git says about the folder of a source. Nothing here decides whether an index is
//! outdated; the content of the files does.
//!
//! A repository may come from anyone, and its settings can name programs. So this only runs
//! commands that read, and turns off file system monitors, hooks and filters. It never
//! writes: `git status` would otherwise refresh the index of the repository.

use serde::Serialize;
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::{env, io};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Revision {
    /// `git`, `none` without a repository, or `unknown` when Git gives no answer.
    pub repository: &'static str,
    /// Why Git gives no answer.
    pub reason: Option<&'static str>,
    /// `None` also before the first commit.
    pub commit: Option<String>,
    /// Changed and untracked files, relative to the source. A new folder is one entry.
    pub uncommitted: Option<Vec<String>>,
}

impl Revision {
    fn without(repository: &'static str, reason: Option<&'static str>) -> Self {
        Self {
            repository,
            reason,
            commit: None,
            uncommitted: None,
        }
    }

    /// `folder` can be a part of a repository or a worktree.
    pub fn of(folder: &Path) -> Self {
        let has_git = |dir: &Path| dir.join(".git").symlink_metadata().is_ok();
        if !folder.ancestors().any(has_git) {
            return Self::without("none", None);
        }
        match inspect(folder) {
            Ok((commit, mut files)) => {
                files.sort();
                Self {
                    repository: "git",
                    reason: None,
                    commit,
                    uncommitted: Some(files),
                }
            }
            Err(reason) => Self::without("unknown", Some(reason)),
        }
    }
}

const FAILED: &str = "git cannot read this repository";

fn inspect(folder: &Path) -> Result<(Option<String>, Vec<String>), &'static str> {
    let filters = filters(folder)?;
    let run = |args: &[&str]| -> Result<Vec<u8>, &'static str> {
        let output = git(folder, &filters, args)?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        let refused = String::from_utf8_lossy(&output.stderr).contains("dubious ownership");
        Err(if refused {
            "git refuses this folder because another user owns it; see safe.directory"
        } else {
            FAILED
        })
    };
    let prefix = run(&["rev-parse", "--show-prefix"])?;
    let prefix = String::from_utf8_lossy(&prefix)
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    let status = run(&[
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--untracked-files=normal",
        "--ignore-submodules=dirty",
        "--no-renames",
        "--",
        ".",
    ])?;
    let mut commit = None;
    let mut files = Vec::new();
    for entry in String::from_utf8_lossy(&status).split('\0') {
        let (kind, rest) = entry.split_once(' ').unwrap_or_default();
        let path = match kind {
            "#" => {
                let id = rest.strip_prefix("branch.oid ");
                commit = commit.or(id.filter(|id| *id != "(initial)").map(str::to_owned));
                None
            }
            "1" => rest.splitn(8, ' ').nth(7),
            "u" => rest.splitn(10, ' ').nth(9),
            "?" => Some(rest),
            _ => None,
        };
        files.extend(path.map(|p| p.strip_prefix(&prefix).unwrap_or(p).to_owned()));
    }
    // Data of nex itself is no change of the project.
    files.retain(|file| {
        let own = |part: &str| {
            [".nex", ".xscanner"]
                .iter()
                .any(|n| part.eq_ignore_ascii_case(n))
        };
        !file.split('/').any(own)
    });
    // Git would look into submodules with the settings of each of them. Do that here, where
    // their programs are turned off as well.
    let listed = run(&["ls-files", "--stage", "-z", "--", "."])?;
    for entry in String::from_utf8_lossy(&listed).split('\0') {
        let Some((_, name)) = entry
            .split_once('\t')
            .filter(|_| entry.starts_with("160000 "))
        else {
            continue;
        };
        let inner = folder.join(name);
        let is_folder = inner.symlink_metadata().is_ok_and(|m| m.is_dir());
        if is_folder && inner.join(".git").symlink_metadata().is_ok() {
            let (_, changed) = inspect(&inner)?;
            files.extend(changed.iter().map(|file| format!("{name}/{file}")));
        }
    }
    Ok((commit, files))
}

/// Settings that turn off every filter that any configuration file defines.
fn filters(folder: &Path) -> Result<Vec<String>, &'static str> {
    let pattern = r"^filter\..*\.(clean|smudge|process|required)$";
    let args = ["config", "--null", "--name-only", "--get-regexp", pattern];
    let output = git(folder, &[], &args)?;
    let mut settings = Vec::new();
    for name in output.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let name = std::str::from_utf8(name).map_err(|_| FAILED)?;
        // On the command line the first `=` ends the name.
        if name.contains('=') {
            return Err("the repository has a filter with an unusual name");
        }
        let value = if name.ends_with(".required") {
            "false"
        } else {
            ""
        };
        settings.push(format!("{name}={value}"));
    }
    Ok(settings)
}

fn git(folder: &Path, settings: &[String], args: &[&str]) -> Result<Output, &'static str> {
    let mut command = Command::new("git");
    command.arg("--no-optional-locks").arg("--no-pager");
    for setting in ["core.fsmonitor=", "core.hooksPath=/dev/null"] {
        command.args(["-c", setting]);
    }
    for setting in settings {
        command.args(["-c", setting]);
    }
    // For example inside of a Git hook these name another repository. Those that only say
    // where the settings of the user are stay.
    let kept = [
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
    ];
    let is_git = |name: &OsString| {
        let name = name.to_string_lossy().to_uppercase();
        name.starts_with("GIT_") && !kept.contains(&&*name)
    };
    for (name, _) in env::vars_os().filter(|(name, _)| is_git(name)) {
        command.env_remove(name);
    }
    command
        // A partial clone could otherwise fetch what is missing.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "none")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => "git is not installed",
            _ => "git cannot be started",
        })
}
