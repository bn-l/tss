//! Cross-checking the native backend against the portable one (plan,
//! section 12.5). Both scan the same tree, through the real workers and
//! engine, and every directory is compared by path: its totals, its status
//! and every file's kind, sizes and flags. Totals alone aren't enough: an
//! MFT reader once put a whole volume under "orphans" while every total
//! stayed right, and only a directory-by-directory comparison caught it.
//!
//! Known differences, each allowed on purpose:
//! - only native backends read the compressed and cloud-placeholder flags;
//! - a directory's device isn't compared: on Linux the native backend gives
//!   mount ids, the portable one device numbers.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use eyre::{Result, eyre};
use tss_ingest::{Engine, Keep, Kept};
use tss_scan::portable::Portable;
use tss_scan::{Backend, Native, Scan, ScanOptions, names, queue};
use tss_tree::{DirFlags, DirId, FileFlags, Tree};

/// What the comparison found.
#[derive(Debug, Default)]
pub struct Report {
    pub dirs: u64,
    pub files: u64,
    /// Each difference, as the directory's path and what differs.
    pub differences: Vec<(String, String)>,
}

/// Scans `path` with both backends and compares the two trees.
///
/// # Errors
///
/// If either scan can't read the root.
#[allow(
    clippy::default_constructed_unit_structs,
    reason = "the native backend is a unit struct on macOS but keeps state on Linux"
)]
pub fn compare(path: &Path) -> Result<Report> {
    let native = scan(Native::default(), path)?;
    let portable = scan(Portable, path)?;
    let mut report = Report::default();
    walk(&native, native.root(), &portable, portable.root(), &mut report);
    Ok(report)
}

fn scan<B>(backend: B, path: &Path) -> Result<Tree>
where
    B: Backend + 'static,
    B::Dir: 'static,
    B::Listing: 'static,
{
    let root = names::to_bytes(path.as_os_str()).into_owned();
    let scan = Arc::new(Scan::new(backend, path.to_owned(), ScanOptions::default()));
    let (send, receive) = queue::bounded(16_384);
    tss_scan::start(scan, tss_scan::default_threads(path), Duration::from_secs(10), send)?;
    let mut engine = Engine::new(&root, Keep::Tree);
    engine.run(&receive, Duration::from_secs(1), |_| {});
    match engine.finish()?.kept {
        Kept::Tree(tree) => Ok(*tree),
        Kept::Totals(_) => Err(eyre!("the engine kept no tree")),
    }
}

/// A file as the comparison sees it: what the tree takes from a backend,
/// less the flags only native backends read.
type Seen = (tss_tree::FileKind, u64, u64, i64, bool, bool);

fn files(tree: &Tree, dir: DirId) -> BTreeMap<Vec<u8>, Seen> {
    tree.files(dir)
        .into_iter()
        .map(|f| {
            let seen = (
                f.kind,
                f.allocated,
                f.apparent,
                f.mtime,
                f.flags.contains(FileFlags::HARD_LINKED),
                f.flags.contains(FileFlags::ERROR),
            );
            (f.name.to_vec(), seen)
        })
        .collect()
}

fn children(tree: &Tree, dir: DirId) -> BTreeMap<Vec<u8>, DirId> {
    tree.children(dir).map(|c| (tree.name(c).to_vec(), c)).collect()
}

/// Compares directory `n` of the native tree with `p` of the portable one,
/// and everything below them.
fn walk(native: &Tree, n: DirId, portable: &Tree, p: DirId, report: &mut Report) {
    let mut found: Vec<String> = Vec::new();
    let (tn, tp) = (native.totals(n), portable.totals(p));
    if tn != tp {
        found.push(format!("totals {tn:?} against {tp:?}"));
    }
    let (sn, sp) = (status(native, n), status(portable, p));
    if sn != sp {
        found.push(format!("status, error and shared size {sn:?} against {sp:?}"));
    }
    let (fn_, fp) = (files(native, n), files(portable, p));
    for (name, seen) in &fn_ {
        match fp.get(name) {
            Some(other) if other == seen => {}
            Some(other) => found.push(format!("file {}: {seen:?} against {other:?}", names::escape(name))),
            None => found.push(format!("file {} only natively", names::escape(name))),
        }
    }
    for name in fp.keys().filter(|name| !fn_.contains_key(*name)) {
        found.push(format!("file {} only portably", names::escape(name)));
    }
    let (cn, cp) = (children(native, n), children(portable, p));
    for name in cp.keys().filter(|name| !cn.contains_key(*name)) {
        found.push(format!("folder {} only portably", names::escape(name)));
    }
    for name in cn.keys().filter(|name| !cp.contains_key(*name)) {
        found.push(format!("folder {} only natively", names::escape(name)));
    }
    report.dirs += 1;
    report.files += fn_.len() as u64;
    let path = names::escape(&native.path(n)).into_owned();
    report
        .differences
        .extend(found.into_iter().map(|what| (path.clone(), what)));
    for (name, &child) in &cn {
        if let Some(&other) = cp.get(name) {
            walk(native, child, portable, other, report);
        }
    }
}

/// What a directory's comparison looks at beyond its totals.
fn status(tree: &Tree, dir: DirId) -> ([bool; 4], Option<(i32, tss_tree::Operation)>, u64) {
    let flags = tree.flags(dir);
    let shown = [
        DirFlags::UNREADABLE,
        DirFlags::OTHER_FS,
        DirFlags::EXCLUDED,
        DirFlags::FIRMLINK,
    ]
    .map(|f| flags.contains(f));
    (shown, tree.error(dir), tree.shared(dir))
}
