//! The journal (plan, section 8.6): each change's intent, written and
//! synced before anything is touched, then its end. A crash leaves an
//! intent with no end, for recovery to finish or report: deletions here
//! ([`crate::recover`]), duplicates replaced in `tss-duplicates`, each in a
//! journal of its own. One JSON object a line; paths as the hex of their
//! bytes ([`hex`]), so any name survives.
//!
//! Several tss processes may share a journal: each write, and each look at
//! what is unfinished, holds the file's lock, so one never empties the
//! journal under an intent another has just written. Each run writes its
//! id with its intents and, while it runs, holds a lock on a file of its
//! own beside the journal: another run's intents are taken for interrupted
//! only once that lock is free, so no tss finishes or reports what another
//! still running is doing.

use std::collections::HashSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use serde_json::{Value as Json, json};
use tracing::warn;

use crate::protect::journal_path;
use crate::{Backing, Exact, Expect, Kind, Mode, Refused, Target};

/// What recovery did with an interrupted deletion.
#[derive(Debug, PartialEq, Eq)]
pub struct Recovered {
    pub target: Target,
    pub result: Result<(), Refused>,
}

/// The next intent's id, for every journal of this process: counted from a
/// place of this process's own, so its ids meet neither an earlier run's nor
/// those of one started at the same tick of the clock, which on Windows is
/// a long one; and one count, so two journals opened at once never give the
/// same id.
static NEXT: std::sync::LazyLock<AtomicU64> = std::sync::LazyLock::new(|| AtomicU64::new(process_id()));

/// What tells this process from every other, before it or beside it.
fn process_id() -> u64 {
    let mut id = Vec::with_capacity(12);
    id.extend(std::process::id().to_le_bytes());
    id.extend(STARTED.to_le_bytes());
    tss_os::fs::fnv1a64(&id)
}

/// Journals opened by this process, for each one's run id.
static OPENED: AtomicU64 = AtomicU64::new(0);

/// When this process first opened a journal: with its id, what tells it
/// from an earlier process the system gave the same id.
static STARTED: std::sync::LazyLock<u64> =
    std::sync::LazyLock::new(|| tss_os::time::unix_nanos(std::time::SystemTime::now()) as u64);

/// The journal file.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    /// This run's id, written with each of its intents: of the process's
    /// id, when it started, and the journal's count in it, so never
    /// another's, running or ended.
    run: u64,
    /// The file beside the journal this run holds locked once it has
    /// written an intent, while it runs.
    running: Mutex<Option<File>>,
}

impl Journal {
    pub fn at(path: PathBuf) -> Journal {
        let count = OPENED.fetch_add(1, Ordering::Relaxed);
        let mut id = Vec::with_capacity(20);
        id.extend(std::process::id().to_le_bytes());
        id.extend(STARTED.to_le_bytes());
        id.extend(count.to_le_bytes());
        Journal {
            path,
            run: tss_os::fs::fnv1a64(&id),
            running: Mutex::new(None),
        }
    }

    /// The file run `run` holds locked while it runs.
    fn run_path(&self, run: u64) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".run-{run}"));
        self.path.with_file_name(name)
    }

    /// Makes this run's file and locks it, once, before its first intent
    /// is written: with the journal's lock held, so no other run tidying
    /// takes it for one ended.
    fn hold_run(&self) -> io::Result<()> {
        let mut held = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            let file = tss_os::fs::open_append_nofollow(&self.run_path(self.run))?;
            // Never waited for: the journal's lock is held, and a run's id
            // is its own.
            file.try_lock().map_err(|e| match e {
                TryLockError::WouldBlock => io::Error::other("another run holds this run's file"),
                TryLockError::Error(e) => e,
            })?;
            *held = Some(file);
        }
        Ok(())
    }

    /// Whether the run that wrote `intent` is running still: this one, once
    /// it has written one, or another whose file is locked.
    fn still_running(&self, intent: &Json) -> bool {
        let Some(run) = intent["run"].as_u64() else {
            return false;
        };
        let ours = run == self.run && self.running.lock().unwrap_or_else(PoisonError::into_inner).is_some();
        ours || tss_os::fs::open_read_nofollow(&self.run_path(run))
            .is_ok_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
    }

    /// Removes the files of runs ended, none of whose intents are left.
    fn forget_ended_runs(&self) {
        let (Some(folder), Some(name)) = (self.path.parent(), self.path.file_name()) else {
            return;
        };
        let mut prefix = name.to_os_string();
        prefix.push(".run-");
        let prefix = prefix.to_string_lossy().into_owned();
        let Ok(entries) = fs::read_dir(if folder.as_os_str().is_empty() {
            Path::new(".")
        } else {
            folder
        }) else {
            return;
        };
        for entry in entries.flatten() {
            let ended = entry
                .file_name()
                .to_str()
                .and_then(|n| n.strip_prefix(&prefix))
                .and_then(|run| run.parse::<u64>().ok())
                .is_some_and(|run| run != self.run && !self.still_running(&json!({ "run": run })));
            if ended {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Appends `records`, a line each, and if `sync`, waits until they are
    /// on the disk itself. On macOS that is `F_FULLFSYNC`, which flushes
    /// the drive's own cache: 3.6 ms a call on a 2026 Mac, against 0.03 ms
    /// for a plain write, so it is done once for a batch, not per record.
    fn append(&self, records: &[Json], sync: bool) -> io::Result<()> {
        let existed = fs::symlink_metadata(&self.path).is_ok();
        let mut f = tss_os::fs::open_append_nofollow(&self.path)?;
        f.lock()?;
        if records.iter().any(|r| r["run"].is_u64()) {
            self.hold_run()?;
        }
        let mut buf = Vec::with_capacity(256 * records.len() + 1);
        // A line a crash cut off is ended first: a record written after it
        // on the same line would be lost with it.
        if !ends_a_line(&f)? {
            buf.push(b'\n');
        }
        for record in records {
            serde_json::to_writer(&mut buf, record).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            buf.push(b'\n');
        }
        f.write_all(&buf)?;
        if sync {
            f.sync_all()?;
            if !existed {
                sync_parent_dir(&self.path);
            }
        }
        Ok(())
    }

    /// Writes down `record`, a JSON object saying what is about to be done,
    /// on the disk before it returns, and returns the id that ends it.
    pub fn intend(&self, record: Json) -> io::Result<u64> {
        Ok(self.intend_all(vec![record])?[0])
    }

    /// Writes down every one of `records`, as [`Journal::intend`] does one,
    /// with one wait for the disk: the ids that end them, in order.
    pub fn intend_all(&self, mut records: Vec<Json>) -> io::Result<Vec<u64>> {
        let ids: Vec<u64> = records
            .iter_mut()
            .map(|record| {
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                record["intent"] = json!(id);
                record["run"] = json!(self.run);
                id
            })
            .collect();
        self.append(&records, true)?;
        Ok(ids)
    }

    /// Writes down that what intent `id` said is finished. Not waited for:
    /// lost to a crash, the intent is found unfinished, checked again and
    /// found done already, which changes nothing.
    pub fn done(&self, id: u64) -> io::Result<()> {
        self.append(&[json!({ "done": id })], false)
    }

    /// Writes down that intent `id` failed cleanly without completing, so a
    /// future recovery will not re-execute it. Not waited for: lost to a
    /// crash, the item is checked again as it was asked, and acted on only
    /// if it is still what was asked about.
    pub fn failed(&self, id: u64) -> io::Result<()> {
        self.append(&[json!({ "failed": id })], false)
    }

    /// Writes down that intents `ids` were called off before anything was
    /// done to their items, as tss stopped: recovery must never act on
    /// them. Waited for, since the item is still there to be acted on.
    pub fn cancelled(&self, ids: &[u64]) -> io::Result<()> {
        let records: Vec<Json> = ids.iter().map(|id| json!({ "cancelled": id })).collect();
        self.append(&records, true)
    }

    /// The intents written and never finished by runs that have ended: a
    /// crash cut them off. Another run's, still running, aren't.
    pub fn interrupted(&self) -> io::Result<Vec<Json>> {
        let file = match tss_os::fs::open_read_nofollow(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        file.lock_shared()?;
        Ok(unfinished(&file)?
            .into_iter()
            .filter(|r| !self.still_running(r))
            .collect())
    }

    /// How many intents interrupted runs left ([`Journal::interrupted`]); with
    /// none, the journal is emptied if it can be: a run killed before it did
    /// left it full of what was all finished, read again at every start.
    ///
    /// # Errors
    ///
    /// If it can't be read.
    pub fn unfinished(&self) -> io::Result<usize> {
        let left = self.interrupted()?.len();
        if left == 0
            && let Err(e) = self.tidy()
        {
            warn!("can't empty a journal with nothing left unfinished in it: {e}");
        }
        Ok(left)
    }

    /// Writes down that `intents`, interrupted, were dealt with: recovered
    /// or reported, never to be again. Then empties the journal if it can.
    ///
    /// # Errors
    ///
    /// If it can't be written.
    pub fn dealt_with(&self, intents: &[Json]) -> io::Result<()> {
        let ends: Vec<Json> = intents
            .iter()
            .filter_map(|r| r["intent"].as_u64())
            .map(|id| json!({ "done": id }))
            .collect();
        if !ends.is_empty() {
            self.append(&ends, true)?;
        }
        self.tidy()
    }

    /// Empties the journal if nothing in it is unfinished, so it doesn't
    /// grow with every change ever made, and forgets the runs ended.
    /// Emptied in place under the lock, never removed: another process
    /// waiting to write would write to the file removed, and its intent be
    /// lost.
    pub fn tidy(&self) -> io::Result<()> {
        let file = match tss_os::fs::open_read_write_nofollow(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        file.lock()?;
        if unfinished(&file)?.is_empty() {
            file.set_len(0)?;
            self.forget_ended_runs();
        }
        Ok(())
    }
}

impl Drop for Journal {
    /// This run's file goes, unlocked first: what it left unfinished is
    /// then interrupted, for the next run to finish.
    fn drop(&mut self) {
        let held = self.running.get_mut().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(file) = held {
            drop(file);
            let _ = fs::remove_file(self.run_path(self.run));
        }
    }
}

/// Whether `file` is empty or ends with a whole line.
fn ends_a_line(mut file: &File) -> io::Result<bool> {
    if file.metadata()?.len() == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8];
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

/// The intents in `file`, read from its start, that no record ends: done,
/// failed or called off.
fn unfinished(file: &File) -> io::Result<Vec<Json>> {
    let mut intents: Vec<Json> = Vec::new();
    let mut finished = HashSet::new();
    for line in BufReader::new(file).lines() {
        // A line cut off by the crash says nothing; it is left out.
        let Ok(record) = serde_json::from_str::<Json>(&line?) else {
            continue;
        };
        if let Some(id) = ["done", "failed", "cancelled"]
            .iter()
            .find_map(|end| record[end].as_u64())
        {
            finished.insert(id);
        } else if record["intent"].is_u64() {
            intents.push(record);
        }
    }
    Ok(intents
        .into_iter()
        .filter(|r| r["intent"].as_u64().is_some_and(|id| !finished.contains(&id)))
        .collect())
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) {}

/// The intent to delete `t` the `mode`'s way. Paths are normalized to absolute
/// paths so recovery from another working directory never hits an unrelated
/// relative path.
pub(crate) fn deleting(t: &Target, mode: &Mode) -> Json {
    let abs_path = journal_path(&t.path);
    let (kind, expect) = match t.expect {
        Expect::Dir { inode } => ("dir", json!({ "inode": inode })),
        Expect::File { kind, size, mtime } => {
            ("file", json!({ "kind": kind_word(kind), "size": size, "mtime": mtime }))
        }
    };
    let mode = match mode {
        Mode::Trash => json!("trash"),
        Mode::Folder(f) => json!({ "folder": hex(&journal_path(f)) }),
        Mode::Permanent => json!("permanent"),
    };
    let mut obj = json!({
        "path": hex(&abs_path),
        "kind": kind,
        "expect": expect,
        "mode": mode,
    });
    if let Some(ex) = t.exact {
        obj["exact"] = json!({
            "device": ex.device,
            "inode": ex.inode.to_string(),
            "mtime_ns": ex.mtime_ns.map(|n| n.to_string()),
            "ctime_ns": ex.ctime_ns.map(|n| n.to_string()),
        });
    }
    // A copy's files and its original's can run to many thousands, too
    // many to write down: only that it is one, which recovery then leaves.
    if t.backing.is_some() {
        obj["copy"] = json!(true);
    }
    obj
}

/// What a deletion's intent says: the target and the way.
pub(crate) fn read_deleting(r: &Json) -> Option<(Target, Mode)> {
    let path = unhex(r["path"].as_str()?)?;
    let e = &r["expect"];
    let expect = match r["kind"].as_str()? {
        "dir" => Expect::Dir {
            inode: e["inode"].as_u64()?,
        },
        "file" => Expect::File {
            kind: match e["kind"].as_str()? {
                "file" => Kind::File,
                "symlink" => Kind::Symlink,
                _ => Kind::Other,
            },
            size: e["size"].as_u64()?,
            mtime: e["mtime"].as_i64()?,
        },
        _ => return None,
    };
    let mode = match &r["mode"] {
        Json::String(s) if s == "trash" => Mode::Trash,
        Json::String(s) if s == "permanent" => Mode::Permanent,
        m => Mode::Folder(unhex(m["folder"].as_str()?)?),
    };
    let exact = r.get("exact").and_then(read_exact);
    // A copy's backing isn't written down: what held its bytes is unknown.
    let backing = r["copy"].as_bool().unwrap_or(false).then(Backing::default);
    Some((
        Target {
            path,
            expect,
            exact,
            backing,
        },
        mode,
    ))
}

fn read_exact(v: &Json) -> Option<Exact> {
    if v.is_null() {
        return None;
    }
    let device = v["device"].as_u64()?;
    let inode = v["inode"].as_str()?.parse::<u128>().ok()?;
    let mtime_ns = match &v["mtime_ns"] {
        Json::Null => None,
        Json::String(s) => Some(s.parse::<i128>().ok()?),
        _ => return None,
    };
    let ctime_ns = match &v["ctime_ns"] {
        Json::Null => None,
        Json::String(s) => Some(s.parse::<i128>().ok()?),
        _ => return None,
    };
    Some(Exact {
        device,
        inode,
        mtime_ns,
        ctime_ns,
    })
}

fn kind_word(k: Kind) -> &'static str {
    match k {
        Kind::File => "file",
        Kind::Symlink => "symlink",
        Kind::Other => "other",
    }
}

/// A path's bytes as hex, so no name is lost.
pub fn hex(path: &Path) -> String {
    tss_scan::names::to_bytes(path.as_os_str())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The path [`hex`] wrote.
pub fn unhex(text: &str) -> Option<PathBuf> {
    let bytes: Option<Vec<u8>> = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect();
    Some(PathBuf::from(tss_scan::names::to_os(&bytes?)))
}
