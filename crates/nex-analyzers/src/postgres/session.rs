//! What earlier statements leave behind for later ones: the schemas of names without one,
//! and temporary tables, which hide others. Transactions and branches can take it back.

use super::walk::Path;
use std::collections::BTreeMap;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Temporary {
    /// It exists, whichever way led here.
    certain: bool,
    /// Whether it outlives the transaction, if all ways agree.
    stays: Option<bool>,
}

#[derive(Debug, Clone, Default)]
pub struct State {
    path: Path,
    /// The path after the transaction, if that is another one.
    path_after: Option<Path>,
    temporary: Rc<BTreeMap<String, Temporary>>,
}

impl State {
    /// What is known when either of two ways led here.
    fn merge(&self, other: &Self) -> Self {
        let path = |a: &Path, b: &Path| if a == b { a.clone() } else { Path::Unknown };
        let after = match (&self.path_after, &other.path_after) {
            (None, None) => None,
            (a, b) => Some(path(
                a.as_ref().unwrap_or(&self.path),
                b.as_ref().unwrap_or(&other.path),
            )),
        };
        let mut temporary = self.temporary.clone();
        if !Rc::ptr_eq(&temporary, &other.temporary) {
            let all = Rc::make_mut(&mut temporary);
            for (name, table) in all.iter_mut() {
                let same = other.temporary.get(name);
                table.certain &= same.is_some_and(|t| t.certain);
                if same.is_some_and(|t| t.stays != table.stays) {
                    table.stays = None;
                }
            }
            for (name, table) in other.temporary.iter() {
                let certain = false;
                let table = Temporary { certain, ..*table };
                all.entry(name.clone()).or_insert(table);
            }
        }
        Self {
            path: path(&self.path, &other.path),
            path_after: after,
            temporary,
        }
    }

    fn end_path(&mut self) {
        if let Some(path) = self.path_after.take() {
            self.path = path;
        }
    }

    fn commit(&mut self) {
        self.end_path();
        if self.temporary.values().any(|t| t.stays != Some(true)) {
            let all = Rc::make_mut(&mut self.temporary);
            all.retain(|_, table| table.stays != Some(false));
            for table in all.values_mut() {
                table.certain &= table.stays.is_some();
                table.stays = Some(true);
            }
        }
    }
}

/// How `ROLLBACK` changes it.
#[derive(Debug, Clone, Default)]
pub struct Session {
    now: State,
    /// Where the transaction began.
    before: State,
    /// The script itself began the transaction. If not, every statement can be one, or
    /// whatever runs the script puts all of it in one.
    open: bool,
}

impl Session {
    pub fn new(path: Path) -> Self {
        let now = State {
            path,
            ..State::default()
        };
        let before = now.clone();
        let open = true;
        Self { now, before, open }
    }

    /// What is known when either of two ways led here.
    pub fn merge(&self, other: &Self) -> Self {
        Self {
            now: self.now.merge(&other.now),
            before: self.before.merge(&other.before),
            open: self.open && other.open,
        }
    }

    pub fn path(&self) -> &Path {
        &self.now.path
    }

    pub fn change_path(&mut self, path: Path, local: bool) {
        let before = std::mem::replace(&mut self.now.path, path);
        if local {
            self.now.path_after.get_or_insert(before);
        } else {
            self.now.path_after = None;
        }
        self.doubt_path();
    }

    /// What only lasts for a transaction may already be over if the script did not begin it.
    fn doubt_path(&mut self) {
        if let Some(after) = self.now.path_after.as_ref().filter(|_| !self.open) {
            let path = std::mem::take(&mut self.now.path);
            self.now.path = path.or(after);
        }
    }

    /// Whether a temporary table has this name. `Some(false)` if nobody can know.
    pub fn hides(&self, name: &str) -> Option<bool> {
        let table = self.now.temporary.get(name)?;
        Some(table.certain && (self.open || table.stays == Some(true)))
    }

    pub fn add_temporary(&mut self, name: &str, stays: bool, if_not_exists: bool) {
        let all = Rc::make_mut(&mut self.now.temporary);
        let old = all.get(name).filter(|_| if_not_exists);
        let table = Temporary {
            certain: true,
            stays: old.is_none_or(|t| t.stays == Some(stays)).then_some(stays),
        };
        all.insert(name.into(), table);
    }

    pub fn remove_temporary(&mut self, name: &str) {
        if self.now.temporary.contains_key(name) {
            Rc::make_mut(&mut self.now.temporary).remove(name);
        }
    }

    pub fn discard_temporary(&mut self) {
        self.now.temporary = Rc::default();
    }

    fn begin(&mut self) {
        if self.open {
            return;
        }
        if self.now.temporary.values().any(|t| t.stays != Some(true)) {
            for table in Rc::make_mut(&mut self.now.temporary).values_mut() {
                table.certain &= table.stays == Some(true);
            }
        }
        self.before = self.now.clone();
        self.before.end_path();
        self.open = true;
    }

    fn commit(&mut self) {
        self.now.commit();
        self.before = self.now.clone();
    }

    fn rollback(&mut self) {
        if self.open {
            self.now = self.before.clone();
        } else {
            self.now = self.now.merge(&self.before);
            self.commit();
        }
    }
}

/// `IF`, `CASE`, a loop or a block with `EXCEPTION`.
struct Branch {
    entry: Session,
    /// After each `CONTINUE` of a loop.
    again: Vec<Session>,
    /// After the ways that came to their end.
    joined: Option<Session>,
    /// One of the ways is always taken.
    complete: bool,
    savepoints: usize,
}

#[derive(Default)]
pub struct Flow {
    pub session: Session,
    savepoints: Vec<(String, State)>,
    branches: Vec<Branch>,
}

impl Flow {
    pub fn begin(&mut self) {
        self.session.begin();
    }

    /// Run code in a string. It has a transaction of its own or takes part in the open one.
    pub fn enter_body(&mut self) -> (Session, Vec<(String, State)>) {
        let outer = self.session.clone();
        self.session.begin();
        (outer, std::mem::take(&mut self.savepoints))
    }

    pub fn leave_body(&mut self, (outer, savepoints): (Session, Vec<(String, State)>)) {
        (self.session.before, self.session.open) = (outer.before, outer.open);
        self.session.doubt_path();
        self.savepoints = savepoints;
    }

    /// `next` tells that another transaction starts at once.
    pub fn commit(&mut self, next: bool) {
        self.session.commit();
        self.session.open = next;
        self.savepoints.clear();
    }

    pub fn rollback(&mut self, next: bool) {
        self.session.rollback();
        self.session.open = next;
        self.savepoints.clear();
    }

    pub fn savepoint(&mut self, name: &str) {
        let now = self.session.now.clone();
        self.savepoints.push((name.into(), now));
    }

    fn find_savepoint(&self, name: &str) -> Option<usize> {
        self.savepoints.iter().rposition(|(known, _)| known == name)
    }

    pub fn release(&mut self, name: &str) {
        if let Some(at) = self.find_savepoint(name) {
            self.savepoints.truncate(at);
        }
    }

    pub fn rollback_to(&mut self, name: &str) {
        match self.find_savepoint(name) {
            Some(at) => {
                self.savepoints.truncate(at + 1);
                self.session.now = self.savepoints[at].1.clone();
            }
            None => {
                let session = &mut self.session;
                session.now = session.now.merge(&session.before);
            }
        }
    }

    // ---- Branches ----------------------------------------------------------------------

    pub fn enter(&mut self) {
        self.branches.push(Branch {
            entry: self.session.clone(),
            again: Vec::new(),
            joined: None,
            complete: false,
            savepoints: self.savepoints.len(),
        });
    }

    /// Another way through the innermost branch starts, maybe the one for all other cases.
    pub fn other(&mut self, last: bool) {
        self.reaches_end(0);
        if let Some(branch) = self.branches.last_mut() {
            branch.complete |= last;
            self.session = branch.entry.clone();
            self.savepoints.truncate(branch.savepoints);
        }
    }

    /// The handlers of a block start where the block did. An error like `duplicate_table`
    /// can also mean that a table is there from an earlier call.
    pub fn failed(&mut self) {
        if let Some(branch) = self.branches.last_mut() {
            let either = branch.entry.now.merge(&self.session.now);
            branch.entry.now.temporary = either.temporary;
        }
        self.other(false);
    }

    /// From here the script can go on after a branch, counted from the innermost one.
    pub fn reaches_end(&mut self, level: usize) {
        if let Some(branch) = self.branches.iter_mut().rev().nth(level) {
            branch.joined = Some(match &branch.joined {
                Some(joined) => joined.merge(&self.session),
                None => self.session.clone(),
            });
        }
    }

    /// The same where the next round of a loop starts.
    pub fn continues(&mut self, level: usize) {
        self.reaches_end(level);
        if let Some(branch) = self.branches.iter_mut().rev().nth(level) {
            branch.again.push(self.session.clone());
        }
    }

    /// `always` if one of the ways was taken for sure.
    pub fn leave(&mut self, always: bool) {
        self.reaches_end(0);
        let Some(branch) = self.branches.pop() else {
            return;
        };
        let joined = branch.joined.unwrap_or_default();
        self.session = match always || branch.complete {
            true => joined,
            false => joined.merge(&branch.entry),
        };
        self.savepoints.truncate(branch.savepoints);
    }

    /// Tables that the first round of the innermost loop hides but the next ones may not.
    pub fn uncovered(&self) -> Vec<String> {
        let Some(branch) = self.branches.last() else {
            return Vec::new();
        };
        let before = &branch.entry;
        let ends = branch.again.iter().chain([&self.session]);
        let same = |end: &&Session| Rc::ptr_eq(&before.now.temporary, &end.now.temporary);
        let ends: Vec<_> = ends.filter(|end| !same(end)).collect();
        let names = before.now.temporary.keys().filter(|name| {
            let gone = |end: &&Session| end.hides(name) != Some(true);
            before.hides(name) == Some(true) && ends.iter().any(gone)
        });
        names.cloned().collect()
    }
}
