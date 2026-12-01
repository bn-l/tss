//! A stand-in for the Smart tab's engine: a handful of name rules shaped like
//! dfdu's, with dfdu's verdict, applied to whatever the demo scan has revealed.

use tss_model::analysis::{CleanAction, Safety, SmartMatch, SmartReport, Verdict};
use tss_model::{Kind, NodeId, TreeRead};

use crate::blueprint::{Blueprint, DEMO_NOW};
use crate::live::DemoTree;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
/// Nothing changed this recently is suggested (dfdu's QUIET_DAYS).
const QUIET_DAYS: u32 = 7;

#[derive(Clone, Copy, Debug)]
struct Rule {
    id: &'static str,
    category: &'static str,
    safety: Safety,
    action: &'static str,
    min_size: u64,
    min_age_days: u32,
    /// Seconds to get it back: a constant plus seconds per GiB.
    cost: (f64, f64),
    why: &'static str,
}

const NODE_MODULES: Rule = Rule {
    id: "node.node_modules",
    category: "Project dependencies",
    safety: Safety::Regenerable,
    action: "delete",
    min_size: 50 * MIB,
    min_age_days: 14,
    cost: (40.0, 30.0),
    why: "npm packages, reinstalled from the lockfile",
};
const RUST_TARGET: Rule = Rule {
    id: "rust.target",
    category: "Project build output",
    safety: Safety::Regenerable,
    action: "cargo clean",
    min_size: 100 * MIB,
    min_age_days: 14,
    cost: (60.0, 90.0),
    why: "Rust build",
};
const VENV: Rule = Rule {
    id: "python.venv",
    category: "Project dependencies",
    safety: Safety::Regenerable,
    action: "delete",
    min_size: 50 * MIB,
    min_age_days: 14,
    cost: (30.0, 40.0),
    why: "Python environment, recreated from pyproject.toml",
};
const USER_CACHE: Rule = Rule {
    id: "sys.user-caches",
    category: "OS and user caches",
    safety: Safety::Safe,
    action: "delete",
    min_size: 50 * MIB,
    min_age_days: 0,
    cost: (2.0, 4.0),
    why: "app cache, rebuilt by the app",
};
const DERIVED: Rule = Rule {
    id: "xcode.derived-data",
    category: "Xcode and Apple simulators",
    safety: Safety::Safe,
    action: "delete",
    min_size: 100 * MIB,
    min_age_days: 0,
    cost: (30.0, 60.0),
    why: "Xcode build products, rebuilt on the next build",
};
const NPM_CACHE: Rule = Rule {
    id: "npm.cache",
    category: "Package manager caches",
    safety: Safety::Safe,
    action: "npm cache clean --force",
    min_size: 50 * MIB,
    min_age_days: 0,
    cost: (5.0, 20.0),
    why: "npm download cache, re-fetched on demand",
};
const CARGO_REGISTRY: Rule = Rule {
    id: "cargo.registry",
    category: "Package manager caches",
    safety: Safety::Regenerable,
    action: "delete",
    min_size: 100 * MIB,
    min_age_days: 30,
    cost: (10.0, 25.0),
    why: "crate downloads, re-fetched on the next build",
};
const LOGS: Rule = Rule {
    id: "sys.logs",
    category: "Logs",
    safety: Safety::Safe,
    action: "delete",
    min_size: 10 * MIB,
    min_age_days: 0,
    cost: (0.0, 0.0),
    why: "old logs",
};
const INSTALLERS: Rule = Rule {
    id: "content.installers-downloads",
    category: "Installers and disk images",
    safety: Safety::Review,
    action: "trash",
    min_size: 0,
    min_age_days: 0,
    cost: (5.0, 20.0),
    why: "installer, re-downloadable",
};
const VIDEOS: Rule = Rule {
    id: "content.large-videos",
    category: "Large video files",
    safety: Safety::Review,
    action: "trash",
    min_size: GIB,
    min_age_days: 0,
    cost: (1e9, 0.0),
    why: "large video",
};

/// The rule matching each candidate node, found once from the blueprint.
#[derive(Clone, Debug, Default)]
pub struct SmartIndex {
    candidates: Vec<(NodeId, Rule)>,
}

impl SmartIndex {
    pub fn build(bp: &Blueprint) -> SmartIndex {
        let name = |i: usize| -> &[u8] { &bp.nodes[i].name };
        let parent_name = |i: usize| bp.nodes[i].parent.map(|p| &*bp.nodes[p as usize].name);
        let has_sibling = |i: usize, sib: &[u8]| {
            bp.nodes[i].parent.is_some_and(|p| {
                bp.nodes[p as usize]
                    .children
                    .iter()
                    .any(|&c| &*bp.nodes[c as usize].name == sib)
            })
        };
        let mut out = Vec::new();
        for i in 1..bp.nodes.len() {
            let n = &bp.nodes[i];
            let rule = match n.kind {
                Kind::Dir if name(i) == b"node_modules" && has_sibling(i, b"package.json") => Some(NODE_MODULES),
                Kind::Dir if name(i) == b"target" && has_sibling(i, b"Cargo.toml") => Some(RUST_TARGET),
                Kind::Dir if name(i) == b".venv" => Some(VENV),
                Kind::Dir if parent_name(i) == Some(b"Caches") => Some(USER_CACHE),
                Kind::Dir if parent_name(i) == Some(b".cache") => Some(USER_CACHE),
                Kind::Dir if parent_name(i) == Some(b"DerivedData") => Some(DERIVED),
                Kind::Dir if name(i) == b".npm" => Some(NPM_CACHE),
                Kind::Dir if name(i) == b"registry" && parent_name(i) == Some(b".cargo") => Some(CARGO_REGISTRY),
                Kind::Dir if name(i) == b"Logs" && parent_name(i) == Some(b"Library") => Some(LOGS),
                Kind::File if parent_name(i) == Some(b"Downloads") && is_installer(name(i)) => Some(INSTALLERS),
                Kind::File if parent_name(i) == Some(b"Movies") => Some(VIDEOS),
                _ => None,
            };
            if let Some(rule) = rule {
                out.push((i as NodeId, rule));
            }
        }
        SmartIndex { candidates: out }
    }

    /// The report for everything revealed so far.
    pub fn report(&self, t: &DemoTree) -> SmartReport {
        let mut matches = Vec::new();
        let mut first_target = true;
        for &(id, rule) in &self.candidates {
            if !t.is_present(id) {
                continue;
            }
            let size = t.disk(id);
            if rule.id == VIDEOS.id && size < rule.min_size {
                continue;
            }
            let scanning = t.flags(id).contains(tss_model::Flags::SCANNING);
            // Build output and dependencies are judged by their project's activity.
            let by_project = matches!(rule.id, "node.node_modules" | "rust.target" | "python.venv");
            let mtime = match t.parent(id) {
                Some(p) if by_project => t.mtime(p),
                _ => t.mtime(id),
            };
            let idle_days = ((DEMO_NOW - mtime) / 86_400).max(0) as u32;
            let mut safety = rule.safety;
            let in_use = t.name(id) == b"com.example.browser";
            let tracked = rule.id == RUST_TARGET.id && std::mem::take(&mut first_target);
            if tracked {
                safety = Safety::Protected;
            }
            let verdict = verdict(rule, safety, size, idle_days, scanning, in_use, tracked);
            let gib = size as f64 / GIB as f64;
            let cost_secs = rule.cost.0 + rule.cost.1 * gib;
            let why = match rule.id {
                "rust.target" => format!(
                    "{}, project idle {}, rebuild ≈ {}",
                    rule.why,
                    days(idle_days),
                    minutes(cost_secs)
                ),
                "node.node_modules" | "python.venv" if idle_days < 2 => "project edited yesterday".to_string(),
                "node.node_modules" | "python.venv" => format!("{}, project idle {}", rule.why, days(idle_days)),
                "content.installers-downloads" => format!("{}, app installed", rule.why),
                _ => rule.why.to_string(),
            };
            matches.push(SmartMatch {
                node: id,
                category: rule.category,
                rule: rule.id,
                safety,
                action: match rule.action {
                    "delete" => CleanAction::Delete,
                    "trash" => CleanAction::Trash,
                    cmd => CleanAction::Native(cmd.to_string()),
                },
                verdict,
                why,
                cost_secs,
                idle_days,
            });
        }
        SmartReport {
            matches,
            purgeable: Some(9 * GIB + 800 * MIB),
        }
    }
}

fn is_installer(name: &[u8]) -> bool {
    [&b".dmg"[..], b".pkg", b".iso", b".xip", b".zip"]
        .iter()
        .any(|e| name.ends_with(e))
}

/// dfdu's verdict: safety level, then use, then scanning, then age, then size.
fn verdict(
    rule: Rule,
    safety: Safety,
    size: u64,
    idle_days: u32,
    scanning: bool,
    in_use: bool,
    tracked: bool,
) -> Verdict {
    let min_age = match safety {
        Safety::Safe => QUIET_DAYS,
        Safety::Regenerable => rule.min_age_days.max(QUIET_DAYS),
        Safety::Protected if tracked => return Verdict::Tracked,
        s => return Verdict::Level(s),
    };
    if in_use {
        Verdict::InUse("browser".into())
    } else if scanning {
        Verdict::Scanning
    } else if idle_days < min_age {
        Verdict::Newer { idle_days }
    } else if size < rule.min_size {
        Verdict::Below(rule.min_size)
    } else if safety == Safety::Safe {
        Verdict::Safe { idle_days }
    } else {
        Verdict::Stale { idle_days }
    }
}

fn days(d: u32) -> String {
    match d {
        0..=1 => "since yesterday".into(),
        2..=60 => format!("{d} days"),
        61..=730 => format!("{} months", d / 30),
        _ => format!("{} years", d / 365),
    }
}

fn minutes(secs: f64) -> String {
    if secs < 90.0 {
        format!("{} s", secs.round() as u64)
    } else {
        format!("{} min", (secs / 60.0).round() as u64)
    }
}
