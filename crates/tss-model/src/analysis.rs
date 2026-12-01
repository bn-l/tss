//! What the Smart and Duplicates tabs show. Engines fill these in; the tabs draw them.

use crate::NodeId;

/// How much is lost by deleting a match, as in dfdu's rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Safety {
    /// A pure cache, rebuilt automatically.
    Safe,
    /// Rebuilt when needed, at a real cost.
    Regenerable,
    /// May hold your own work.
    Review,
    /// Reported only, or cleaned by the owning tool.
    Manual,
    /// Never offered.
    Protected,
}

impl Safety {
    pub const ALL: [Safety; 5] = [
        Safety::Safe,
        Safety::Regenerable,
        Safety::Review,
        Safety::Manual,
        Safety::Protected,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Safety::Safe => "Safe",
            Safety::Regenerable => "Regenerable",
            Safety::Review => "Review",
            Safety::Manual => "Manual",
            Safety::Protected => "Protected",
        }
    }
}

/// What cleaning a match does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CleanAction {
    Trash,
    Delete,
    /// The owning tool's own command, as shown to the user.
    Native(String),
    Evict,
    Report,
}

impl CleanAction {
    pub fn label(&self) -> &str {
        match self {
            CleanAction::Trash => "trash",
            CleanAction::Delete => "delete",
            CleanAction::Native(cmd) => cmd,
            CleanAction::Evict => "evict",
            CleanAction::Report => "report",
        }
    }
}

/// Why a match is or is not suggested, in dfdu's order of checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Suggested: safe, big enough, quiet for a week.
    Safe { idle_days: u32 },
    /// Suggested: regenerable, big enough, idle for at least the rule's age.
    Stale { idle_days: u32 },
    /// Not suggested at this safety level.
    Level(Safety),
    /// Not: a program that owns it is running.
    InUse(String),
    /// Not: tracked by git.
    Tracked,
    /// Not: still being scanned.
    Scanning,
    /// Not: changed this many days ago, within the quiet period.
    Newer { idle_days: u32 },
    /// Not: below the rule's minimum size.
    Below(u64),
}

impl Verdict {
    pub fn suggested(&self) -> bool {
        matches!(self, Verdict::Safe { .. } | Verdict::Stale { .. })
    }
}

/// One match of a cleanup rule.
#[derive(Clone, Debug)]
pub struct SmartMatch {
    pub node: NodeId,
    pub category: &'static str,
    pub rule: &'static str,
    pub safety: Safety,
    pub action: CleanAction,
    pub verdict: Verdict,
    /// One line of evidence for goal mode, such as "project idle 4 months".
    pub why: String,
    /// Estimated seconds to get it back after deleting it.
    pub cost_secs: f64,
    /// Days since it was last used, from the best evidence available.
    pub idle_days: u32,
}

/// Everything the Smart tab shows.
#[derive(Clone, Debug, Default)]
pub struct SmartReport {
    pub matches: Vec<SmartMatch>,
    /// macOS purgeable space, freed by the system on demand.
    pub purgeable: Option<u64>,
}

/// Whether a duplicate group is of files or of whole folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DupeKind {
    File,
    Folder,
}

/// Copies with identical content.
#[derive(Clone, Debug)]
pub struct DupeGroup {
    pub kind: DupeKind,
    pub members: Vec<NodeId>,
    /// Size of one copy.
    pub size: u64,
    /// Bytes that removing every copy but the original would free.
    pub reclaimable: u64,
    /// The copies already share their blocks, so nothing would be freed.
    pub already_clones: bool,
    /// Index into `members` of the proposed original.
    pub original: usize,
}

/// Where the duplicate search is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DupeProgress {
    /// Waiting for the scan of the current folder to finish.
    WaitingForScan,
    Hashing {
        candidates: u64,
        bytes_total: u64,
        bytes_read: u64,
    },
    Done {
        bytes_read: u64,
    },
}

/// Everything the Duplicates tab shows.
#[derive(Clone, Debug)]
pub struct DupeReport {
    pub progress: DupeProgress,
    /// From sizes alone: what duplicates could be at most.
    pub upper_bound: u64,
    /// What they are at least and at most, given the hashing so far.
    pub range: (u64, u64),
    pub groups: Vec<DupeGroup>,
}

impl Default for DupeReport {
    fn default() -> Self {
        DupeReport {
            progress: DupeProgress::WaitingForScan,
            upper_bound: 0,
            range: (0, 0),
            groups: Vec::new(),
        }
    }
}
