//! Run an analyzer in another process.
//!
//! Protocol version 2 uses one JSON object per line, in UTF-8 and with `type` as the tag.
//! Names and values are those of [`nex_core::analysis`].
//!
//! ```text
//! nex     {"type":"hello","protocol":2,"jobs":2,"process":4711}
//! nex     {"type":"analyze","id":0,"language":"tsql","database_kind":"sqlserver",
//!          "file":"SaveOrder.sql","parameters":"","text":"CREATE PROCEDURE ..."}
//! nex     {"type":"end","count":1}
//! worker  {"type":"hello","protocol":2,"analyzers":[{"language":"tsql","database_kind":"sqlserver"}]}
//! worker  {"type":"result","id":0,"language":"tsql","database_kind":"sqlserver",
//!          "definitions":[...],"references":[...],"findings":[...],"fragments":[],
//!          "surroundings":"e3b0c442..."}
//! worker  {"type":"end","count":1}
//! ```
//!
//! `jobs` is the most files that the worker may analyze at the same time. nex never runs two
//! workers at once, so this limits the whole scan. `process` is the ID of nex. A worker that
//! outlives it stops, because nobody would read its results.
//!
//! The hello of nex has `"sql_calls":[{"type":"DbHelper","methods":["RunSql"],"sql_argument":0}]`
//! when the settings declare such methods and the analyzer reads them.
//!
//! `"database"` is the database that a script starts in. It is left out when nobody knows it.
//!
//! An analyzer that needs all files at once also gets `"source"`, an ID, and `"path"`, the
//! place of the file. For a binary file `text` is empty; the worker may read it there.
//!
//! Version 2 added `content` to definitions and `surroundings` to results: hashes that tell
//! which part of a file changed. A worker may leave them out.
//!
//! The worker then exits with code 0. Results may come in any order. Anything else fails
//! the scan: another version, unreadable or missing output, an early end, a failure exit
//! code or silence. stderr is only passed on to the user.
//!
//! With the environment variable `NEX_TIMING`, nex and the worker each write one line of JSON
//! to stderr that tells what the call cost. `scripts/nex/measure.py` reads them.
//!
//! The hello of a worker also has `"version":"0.1.0"`, which it takes from the same
//! `Cargo.toml` as nex when it is built. nex only accepts its own version.

use crate::Jobs;
use nex_core::analysis::{Analysis, SourceAnalyzer, SqlCall, Unit};
use nex_core::error::{Error, Result};
use nex_core::fingerprint::{self, Fingerprint};
use nex_core::DatabaseRules;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::env::{self, consts::EXE_SUFFIX};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub const PROTOCOL: u32 = 2;
/// Protects nex from a worker that never ends its line.
const MAX_LINE: u64 = 256 * 1024 * 1024;

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request<'a> {
    Hello {
        protocol: u32,
        jobs: usize,
        process: u32,
        #[serde(skip_serializing_if = "<[SqlCall]>::is_empty")]
        sql_calls: &'a [SqlCall],
    },
    Analyze {
        id: usize,
        language: &'a str,
        database_kind: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        database: Option<&'a str>,
        #[serde(skip_serializing_if = "str::is_empty")]
        source: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        path: Option<&'a str>,
        file: &'a str,
        parameters: &'a str,
        text: &'a str,
    },
    End {
        count: usize,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Response {
    Hello {
        protocol: u32,
        version: Option<String>,
        /// Not needed to recognize another version.
        #[serde(default)]
        analyzers: Vec<Served>,
    },
    Result {
        id: usize,
        #[serde(flatten)]
        analysis: Analysis,
    },
    End {
        count: usize,
    },
}

#[derive(Deserialize)]
struct Served {
    language: String,
    database_kind: String,
}

/// All packages of the workspace share it, and the workers read it from the same file.
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Worker {
    program: PathBuf,
    language: &'static str,
    extensions: &'static [&'static str],
    rules: Option<&'static (dyn DatabaseRules + Sync)>,
    patience: Duration,
    /// File types that are not text, when the worker needs all files at once.
    projects: Option<&'static [&'static str]>,
    environment: Vec<(OsString, OsString)>,
    release: Option<&'static str>,
    reads_sql_calls: bool,
    jobs: Jobs,
    /// Tells `scripts/nex/install.sh` and `uninstall.sh` not to delete an installed worker as
    /// long as this process may start it. They lock the same file exclusively. Windows keeps
    /// folders with open files anyway.
    _in_use: Option<File>,
}

/// What one call of a worker cost. Its own work and the pipes make up the rest.
struct Timing {
    begin: Instant,
    /// Writing the requests as JSON.
    encode: Duration,
    /// Until the first answer. .NET has started then.
    start: Cell<Option<Duration>>,
    /// Reading the results as JSON.
    decode: Cell<Duration>,
}

impl Timing {
    fn decoded(&self, begin: Instant) {
        self.decode.set(self.decode.get() + begin.elapsed());
        if self.start.get().is_none() {
            self.start.set(Some(self.begin.elapsed()));
        }
    }

    fn report(&self, language: &str, files: usize) {
        if env::var_os("NEX_TIMING").is_none_or(|v| v.is_empty()) {
            return;
        }
        let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
        let line = serde_json::json!({
            "timing": language, "files": files, "total_ms": ms(self.begin.elapsed()),
            "encode_ms": ms(self.encode), "decode_ms": ms(self.decode.get()),
            "start_ms": ms(self.start.get().unwrap_or_default()),
        });
        eprintln!("{line}");
    }
}

/// Beside every installed worker.
const INSTALLED: &str = "VERSION";

/// Without a lock the scan still notices when the worker goes away, but fails then.
fn hold(program: &Path) -> Option<File> {
    let file = File::open(program.with_file_name(INSTALLED)).ok()?;
    file.try_lock_shared().is_ok().then_some(file)
}

impl Worker {
    /// `program` is an executable, or a `.dll` that needs the `dotnet` command.
    /// `patience` is the longest time without any answer.
    pub fn new(
        program: PathBuf,
        language: &'static str,
        extensions: &'static [&'static str],
        rules: Option<&'static (dyn DatabaseRules + Sync)>,
        patience: Duration,
    ) -> Self {
        Self {
            _in_use: hold(&program),
            program,
            language,
            extensions,
            rules,
            patience,
            projects: None,
            environment: Vec::new(),
            release: None,
            reads_sql_calls: false,
            jobs: Jobs::default(),
        }
    }

    /// The worker needs the files of all sources at once, and opens `binaries` itself.
    pub fn projects(mut self, binaries: &'static [&'static str]) -> Self {
        self.projects = Some(binaries);
        self
    }

    /// Tell the worker which methods people declared to run SQL.
    pub fn sql_calls(mut self) -> Self {
        self.reads_sql_calls = true;
        self
    }

    /// Reject a worker that does not come from this version of nex.
    pub fn release(mut self, version: &'static str) -> Self {
        self.release = Some(version);
        self
    }

    pub fn jobs(mut self, jobs: Jobs) -> Self {
        self.jobs = jobs;
        self
    }

    pub fn env(mut self, name: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.environment.push((name.into(), value.into()));
        self
    }

    fn database_kind(&self) -> &str {
        self.rules.map_or("", |rules| rules.kind())
    }

    fn failed(&self, reason: impl std::fmt::Display) -> Error {
        let language = self.language;
        Error::new(
            "worker_failed",
            format!("the {language} worker {reason}; nothing was published"),
        )
    }

    fn start(&self) -> Result<Process> {
        let is_dll = |path: &PathBuf| path.extension().is_some_and(|e| e == "dll");
        let mut command = if is_dll(&self.program) {
            let mut command = Command::new("dotnet");
            command.arg(&self.program);
            command
        } else {
            Command::new(&self.program)
        };
        command
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map(Process)
            .map_err(|e| self.failed(format!("could not start: {e}")))
    }

    fn requests(&self, units: &[Unit], sql_calls: &[SqlCall]) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        let mut push = |request: &Request| -> Result<()> {
            serde_json::to_writer(&mut bytes, request).map_err(io::Error::from)?;
            bytes.push(b'\n');
            Ok(())
        };
        push(&Request::Hello {
            protocol: PROTOCOL,
            jobs: self.jobs.0,
            process: std::process::id(),
            sql_calls,
        })?;
        for (id, unit) in units.iter().enumerate() {
            push(&Request::Analyze {
                id,
                language: self.language,
                database_kind: self.database_kind(),
                database: unit.database.as_deref(),
                source: &unit.source,
                path: unit.path.as_deref().and_then(|p| p.to_str()),
                file: &unit.file,
                parameters: &unit.parameters,
                text: &unit.text,
            })?;
        }
        let count = units.len();
        push(&Request::End { count })?;
        Ok(bytes)
    }

    fn next(
        &self,
        lines: &Lines,
        timing: &Timing,
    ) -> std::result::Result<Option<Response>, String> {
        let line = match lines.recv_timeout(self.patience) {
            Ok(line) => line.map_err(|e| format!("could not be read: {e}"))?,
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
            Err(RecvTimeoutError::Timeout) => {
                return Err(format!("did not answer for {:?}", self.patience))
            }
        };
        let begin = Instant::now();
        let response = serde_json::from_slice(&line);
        timing.decoded(begin);
        response
            .map(Some)
            .map_err(|e| format!("sent an invalid line: {e}"))
    }

    fn receive(
        &self,
        lines: &Lines,
        count: usize,
        timing: &Timing,
    ) -> std::result::Result<Vec<Analysis>, String> {
        let early = || "stopped before it was finished".to_owned();
        match self.next(lines, timing)?.ok_or_else(early)? {
            Response::Hello { protocol, .. } if protocol != PROTOCOL => {
                return Err(format!(
                "uses protocol {protocol} but this nex needs {PROTOCOL}; install matching versions"
            ))
            }
            Response::Hello { version, .. }
                if self.release.is_some_and(|r| version.as_deref() != Some(r)) =>
            {
                let program = self.program.display();
                let found = version.map_or("does not tell its version".into(), |v| {
                    format!("is version {v}")
                });
                return Err(format!(
                    "at {program} {found} but this is nex {}; install or build matching versions",
                    self.release.unwrap_or_default()
                ));
            }
            Response::Hello { analyzers, .. } => {
                let wanted = |a: &Served| {
                    a.language == self.language && a.database_kind == self.database_kind()
                };
                if !analyzers.iter().any(wanted) {
                    return Err("does not offer the needed analyzer".into());
                }
            }
            _ => return Err("did not start with hello".into()),
        }
        let mut results: Vec<Option<Analysis>> = (0..count).map(|_| None).collect();
        loop {
            match self.next(lines, timing)?.ok_or_else(early)? {
                Response::Result { id, analysis } => match results.get_mut(id) {
                    Some(slot @ None) => *slot = Some(analysis),
                    _ => return Err(format!("sent an unexpected result {id}")),
                },
                Response::End { count: sent } if sent == count => break,
                _ => return Err("lost count of its results".into()),
            }
        }
        if self.next(lines, timing)?.is_some() {
            return Err("continued after the end".into());
        }
        let complete: Option<Vec<_>> = results.into_iter().collect();
        complete.ok_or_else(|| "left out a result".into())
    }
}

type Lines = Receiver<io::Result<Vec<u8>>>;

impl SourceAnalyzer for Worker {
    fn language(&self) -> &str {
        self.language
    }

    fn extensions(&self) -> &[&str] {
        self.extensions
    }

    fn database(&self) -> Option<&dyn DatabaseRules> {
        self.rules.map(|rules| rules as &dyn DatabaseRules)
    }

    fn needs_all_files(&self) -> bool {
        self.projects.is_some()
    }

    fn binaries(&self) -> &[&str] {
        self.projects.unwrap_or_default()
    }

    /// The program, its libraries and settings, and the .NET that runs it.
    fn identity(&self) -> Option<String> {
        let folder = self.program.parent()?;
        // An installed worker brings its .NET and ignores all others.
        let own_runtime = ["coreclr.dll", "libcoreclr.so"]
            .iter()
            .any(|name| folder.join(name).is_file());
        let mut all = Fingerprint::new("worker").with(PROTOCOL.to_string());
        let mut files = vec![self.program.clone()];
        for entry in fs::read_dir(folder).ok()? {
            let path = entry.ok()?.path();
            let is_part = |e: &OsStr| {
                ["dll", "json", "so"]
                    .iter()
                    .any(|p| e.eq_ignore_ascii_case(p))
            };
            if path != self.program && path.extension().is_some_and(is_part) && path.is_file() {
                files.push(path);
            }
        }
        files.sort();
        for path in files {
            all.add(path.file_name()?.as_encoded_bytes());
            all.add(fingerprint::of_file(&path).ok()?);
        }
        let mut settings = self.environment.clone();
        settings.extend(env::vars_os().filter(|(name, _)| {
            let name = name.to_string_lossy().to_uppercase();
            let is_place = name.starts_with("DOTNET_ROOT");
            (name.starts_with("DOTNET_") || name.starts_with("COMPLUS_"))
                && !(own_runtime && is_place)
        }));
        settings.sort();
        for (name, value) in settings {
            all.add(name.as_encoded_bytes());
            all.add(value.as_encoded_bytes());
        }
        if !own_runtime {
            runtimes().iter().for_each(|version| all.add(version));
        }
        Some(all.finish())
    }

    fn analyze(&self, units: &[Unit]) -> Result<Vec<Analysis>> {
        self.analyze_with(units, &[])
    }

    fn reads_sql_calls(&self) -> bool {
        self.reads_sql_calls
    }

    /// Starts one process per batch, so nothing remains between scans.
    fn analyze_with(&self, units: &[Unit], calls: &[SqlCall]) -> Result<Vec<Analysis>> {
        if units.is_empty() {
            return Ok(Vec::new());
        }
        let begin = Instant::now();
        let requests = self.requests(units, if self.reads_sql_calls { calls } else { &[] })?;
        let timing = Timing {
            begin,
            encode: begin.elapsed(),
            start: Cell::default(),
            decode: Cell::default(),
        };
        let mut process = self.start()?;
        let mut stdin = process.0.stdin.take().expect("stdin is piped");
        let stdout = process.0.stdout.take().expect("stdout is piped");
        // Write and read at the same time: both pipes are smaller than a batch. The
        // threads end with the pipes, which `Process` closes by killing the worker.
        let (done, written) = channel();
        thread::spawn(move || done.send(stdin.write_all(&requests)));
        let (sender, lines) = sync_channel(16);
        thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                let read = stdout.by_ref().take(MAX_LINE).read_until(b'\n', &mut line);
                let message = match read {
                    Ok(0) => return,
                    // Without its line end the message may be cut off.
                    Ok(_) if line.last() != Some(&b'\n') => Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "the last line is incomplete or too long",
                    )),
                    Ok(_) => Ok(line),
                    Err(error) => Err(error),
                };
                let last = message.is_err();
                if sender.send(message).is_err() || last {
                    return;
                }
            }
        });
        let received = self.receive(&lines, units.len(), &timing);
        // After a failure the exit code can still explain it, but is not worth waiting for.
        let patience = match &received {
            Ok(_) => self.patience,
            Err(_) => self.patience.min(Duration::from_millis(500)),
        };
        let status = process.wait(patience)?;
        let hint = status.map_or("", needs);
        match (received, status) {
            (Err(reason), Some(status)) if !status.success() => {
                Err(self.failed(format!("{reason} ({status}){hint}")))
            }
            (Err(reason), _) => Err(self.failed(reason)),
            (Ok(_), None) => Err(self.failed("did not exit")),
            (Ok(_), Some(status)) if !status.success() => {
                Err(self.failed(format!("failed at the end ({status}){hint}")))
            }
            (Ok(results), Some(_)) => match written.recv_timeout(self.patience) {
                Ok(Ok(())) => {
                    timing.report(self.language, units.len());
                    Ok(results)
                }
                _ => Err(self.failed("did not read all files")),
            },
        }
    }
}

/// .NET ends like this without a library of the system, and says on stderr which one.
fn needs(status: ExitStatus) -> &'static str {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::ExitStatusExt;
        // An abort, also as a shell reports it, and a program whose libraries are not found.
        if status.signal() == Some(6) || matches!(status.code(), Some(134 | 127)) {
            return "; its messages tell why. A scan needs glibc, libstdc++ and OpenSSL (libssl) on this system";
        }
    }
    let _ = status;
    ""
}

/// The worker that came with this nex.
fn shipped(name: &str) -> Result<Option<PathBuf>> {
    let missing = |reason: String| {
        let message = format!("{reason}; nothing was scanned");
        Error::new("worker_not_found", message)
    };
    // The real place, also when nex was started by a link.
    let nex = env::current_exe()
        .and_then(|nex| nex.canonicalize())
        .map_err(|e| missing(format!("the folder of nex could not be read: {e}")))?;
    let beside = nex.with_file_name(name);
    if beside.is_file() {
        return Ok(Some(nex_core::plain(&beside)));
    }
    // On Linux nex itself is in a folder of `versions`. Without its workers that folder is
    // damaged, or an update removes it right now.
    let folder = nex.parent().and_then(Path::parent);
    if folder.is_some_and(|folder| folder.ends_with("versions")) {
        let beside = nex_core::plain(&beside);
        return Err(missing(format!(
            "{} does not exist, but nex needs it; run nex again, or install it again if this stays",
            beside.display()
        )));
    }
    // On Windows `bin` has only nex, and the rest is in a folder per version. So replacing
    // nex.exe is all it takes to switch to the workers of another version.
    let versions = nex.parent().map(|bin| bin.with_file_name("versions"));
    let Some(versions) = versions.filter(|folder| folder.is_dir()) else {
        return Ok(None);
    };
    let installed = nex_core::plain(&versions.join(VERSION).join(name));
    if installed.is_file() {
        return Ok(Some(installed));
    }
    let installed = installed.display();
    Err(missing(format!(
        "{installed} does not exist, but nex {VERSION} needs it; install nex again"
    )))
}

/// Never searches the current folder or PATH, so a scanned project cannot supply it.
///
/// Without a worker the scan continues and reports gaps. A wrong setting is an error
/// instead: such a snapshot would replace a complete one because of a typo.
pub(crate) fn find(variable: &str, name: &str) -> Result<std::result::Result<PathBuf, String>> {
    if let Some(path) = env::var_os(variable).filter(|v| !v.is_empty()) {
        let found = PathBuf::from(&path).canonicalize().ok();
        return match found.filter(|path| path.is_file()) {
            Some(path) => Ok(Ok(nex_core::plain(&path))),
            None => Err(Error::new(
                "worker_not_found",
                format!("{variable} is {path:?}, which is not a file; nothing was scanned"),
            )),
        };
    }
    let name = format!("{name}{EXE_SUFFIX}");
    Ok(shipped(&name)?
        .ok_or_else(|| format!("{name} is not next to nex and {variable} is not set")))
}

/// Versions of .NET that can run a worker. Its libraries are part of what C# code means.
fn runtimes() -> BTreeSet<String> {
    let mut roots: Vec<PathBuf> = ["DOTNET_ROOT", "DOTNET_ROOT_X64", "DOTNET_ROOT_ARM64"]
        .iter()
        .filter_map(env::var_os)
        .map(PathBuf::from)
        .collect();
    if cfg!(windows) {
        let programs = env::var_os("ProgramFiles").map(PathBuf::from);
        roots.extend(programs.map(|p| p.join("dotnet")));
    } else {
        let usual = [
            "/usr/share/dotnet",
            "/usr/lib/dotnet",
            "/usr/local/share/dotnet",
        ];
        roots.extend(usual.map(PathBuf::from));
        let recorded = fs::read_to_string("/etc/dotnet/install_location");
        roots.extend(recorded.ok().map(|path| path.trim().into()));
    }
    let program = format!("dotnet{EXE_SUFFIX}");
    let path = env::var_os("PATH").unwrap_or_default();
    let found = env::split_paths(&path).find_map(|dir| dir.join(&program).canonicalize().ok());
    roots.extend(found.as_deref().and_then(Path::parent).map(Path::to_owned));
    let shared = roots
        .iter()
        .map(|root| root.join("shared/Microsoft.NETCore.App"));
    shared
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned()))
        .collect()
}

/// Never outlives the batch.
struct Process(Child);

impl Process {
    fn wait(&mut self, patience: Duration) -> io::Result<Option<ExitStatus>> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(Some(status));
            }
            if start.elapsed() >= patience {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
