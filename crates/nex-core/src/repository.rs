//! What Git says about the folder of a source. Nothing here decides whether an index is
//! outdated; the content of the files does.
//!
//! A repository may come from anyone, and its settings can name programs. So this only runs
//! commands that read, and turns off file system monitors, hooks and filters. It never
//! writes: `git status` would otherwise refresh the index of the repository.

use serde::Serialize;
use std::env::{self, consts::EXE_SUFFIX};
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Revision {
    /// `git`, `none` without a repository, or `unknown` when Git gives no answer.
    pub repository: &'static str,
    /// Why Git gives no answer.
    pub reason: Option<&'static str>,
    /// `None` also before the first commit.
    pub commit: Option<String>,
    /// Changed and untracked files, relative to the source. A new folder is one entry, and
    /// `.` when it is the source itself.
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

    /// Nobody looked.
    pub(crate) fn unknown() -> Self {
        Self::without("unknown", None)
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

/// For each command. Large repositories take seconds. Longer means that it is stuck, for
/// example because a file that Git reads is a pipe.
const PATIENCE: Duration = Duration::from_secs(60);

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
        files.extend(path.map(|p| match p.strip_prefix(&prefix).unwrap_or(p) {
            "" => ".".to_owned(),
            file => file.to_owned(),
        }));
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
    let mut command = Command::new(find().ok_or("git is not installed")?);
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
        .stdin(Stdio::null());
    run(command, PATIENCE)
}

/// Only absolute folders of PATH count. The others would be searched inside of the source,
/// where the command runs, and the source could then supply the program.
fn find() -> Option<PathBuf> {
    let is_program = |path: &PathBuf| {
        #[cfg(unix)]
        let can_run = |meta: std::fs::Metadata| {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let can_run = |meta: std::fs::Metadata| meta.is_file();
        path.metadata().is_ok_and(can_run)
    };
    let path = env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    let folders = env::split_paths(&path).filter(|folder| folder.is_absolute());
    let mut programs = folders.map(|folder| folder.join(format!("git{EXE_SUFFIX}")));
    programs.find(is_program)
}

fn run(mut command: Command, patience: Duration) -> Result<Output, &'static str> {
    const STUCK: &str = "git did not answer in time";
    let start = Instant::now();
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = child.map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => "git is not installed",
        _ => "git cannot be started",
    })?;
    // Read both at the same time, since a full pipe stops the program. The threads end with
    // the pipes, and nobody waits for them after that.
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        let (sender, answer) = channel();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe.map_or(Ok(0), |mut pipe| pipe.read_to_end(&mut bytes));
            sender.send(result.map(|_| bytes))
        });
        answer
    };
    let stdout = read(child.stdout.take().map(|pipe| Box::new(pipe) as _));
    let stderr = read(child.stderr.take().map(|pipe| Box::new(pipe) as _));
    let left = || patience.saturating_sub(start.elapsed());
    let mut finish = || -> Result<Output, &'static str> {
        let stdout = stdout.recv_timeout(left()).map_err(|_| STUCK)?;
        let stderr = stderr.recv_timeout(left()).map_err(|_| STUCK)?;
        Ok(Output {
            stdout: stdout.map_err(|_| FAILED)?,
            stderr: stderr.map_err(|_| FAILED)?,
            status: wait(&mut child, left()).ok_or(STUCK)?,
        })
    };
    let result = finish();
    if result.is_err() {
        // A program that cannot even be stopped must not stop nex.
        let _ = child.kill();
        wait(&mut child, Duration::from_secs(1));
    }
    result
}

fn wait(child: &mut Child, patience: Duration) -> Option<std::process::ExitStatus> {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if start.elapsed() < patience => thread::sleep(Duration::from_millis(2)),
            _ => return None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_stuck_program_is_stopped_and_long_answers_are_complete() {
        let start = Instant::now();
        for script in ["sleep 30", "exec sleep 30 >&- 2>&-", "echo x; sleep 30 &"] {
            let result = run(shell(script), Duration::from_millis(200));
            assert_eq!(result.unwrap_err(), "git did not answer in time");
        }
        assert!(start.elapsed() < Duration::from_secs(20));

        let script = "head -c 300000 /dev/zero >&2; head -c 300000 /dev/zero; exit 3";
        let output = run(shell(script), PATIENCE).unwrap();
        assert_eq!(
            (output.stdout.len(), output.stderr.len()),
            (300_000, 300_000)
        );
        assert_eq!(output.status.code(), Some(3));
    }
}
