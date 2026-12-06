//! The journal (plan, section 8.6): each change's intent, written and
//! synced before anything is touched, then its end. A crash leaves an
//! intent with no end, for recovery to finish or report: deletions here
//! ([`crate::recover`]), duplicates replaced in `tss-duplicates`, each in a
//! journal of its own. One JSON object a line; paths as the hex of their
//! bytes ([`hex`]), so any name survives.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value as Json, json};

use crate::{Expect, Kind, Mode, Refused, Target};

/// What recovery did with an interrupted deletion.
#[derive(Debug, PartialEq, Eq)]
pub struct Recovered {
    pub target: Target,
    pub result: Result<(), Refused>,
}

/// The journal file.
#[derive(Debug)]
pub struct Journal {
    path: PathBuf,
    next: AtomicU64,
}

impl Journal {
    pub fn at(path: PathBuf) -> Journal {
        // Ids from the clock, so this run's never meet an earlier run's.
        let start = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        Journal {
            path,
            next: AtomicU64::new(start),
        }
    }

    fn append(&self, record: &Json) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut f = OpenOptions::new().create(true).append(true).open(&self.path)?;
        writeln!(f, "{record}")?;
        f.sync_all()
    }

    /// Writes down `record`, a JSON object saying what is about to be done,
    /// and returns the id that ends it.
    pub fn intend(&self, mut record: Json) -> io::Result<u64> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        record["intent"] = json!(id);
        self.append(&record)?;
        Ok(id)
    }

    /// Writes down that what intent `id` said is finished.
    pub fn done(&self, id: u64) -> io::Result<()> {
        self.append(&json!({ "done": id }))
    }

    /// The intents written and never finished.
    pub fn interrupted(&self) -> io::Result<Vec<Json>> {
        let file = match fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut intents: Vec<Json> = Vec::new();
        let mut done = Vec::new();
        for line in BufReader::new(file).lines() {
            // A line cut off by the crash says nothing; it is left out.
            let Ok(record) = serde_json::from_str::<Json>(&line?) else {
                continue;
            };
            if let Some(id) = record["done"].as_u64() {
                done.push(id);
            } else if record["intent"].is_u64() {
                intents.push(record);
            }
        }
        Ok(intents
            .into_iter()
            .filter(|r| r["intent"].as_u64().is_some_and(|id| !done.contains(&id)))
            .collect())
    }

    /// Empties the journal, once what it held is dealt with.
    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// The intent to delete `t` the `mode`'s way.
pub(crate) fn deleting(t: &Target, mode: &Mode) -> Json {
    let (kind, expect) = match t.expect {
        Expect::Dir { inode } => ("dir", json!({ "inode": inode })),
        Expect::File { kind, size, mtime } => {
            ("file", json!({ "kind": kind_word(kind), "size": size, "mtime": mtime }))
        }
    };
    let mode = match mode {
        Mode::Trash => json!("trash"),
        Mode::Folder(f) => json!({ "folder": hex(f) }),
        Mode::Permanent => json!("permanent"),
    };
    json!({ "path": hex(&t.path), "kind": kind, "expect": expect, "mode": mode })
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
    Some((Target { path, expect }, mode))
}

fn kind_word(k: Kind) -> &'static str {
    match k {
        Kind::File => "file",
        Kind::Symlink => "symlink",
        Kind::Other => "other",
    }
}

/// A path's bytes as hex, so no name is lost.
pub fn hex(path: &std::path::Path) -> String {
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
